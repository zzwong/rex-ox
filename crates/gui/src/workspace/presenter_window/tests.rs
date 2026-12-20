use super::pane_window::{PaneDropSizing, pane_window_revision};
use super::post_restore::RestoreRead;
use super::*;
use crate::workspace::{
    Attachment, Command, Ordered, ordered_queue, terminal_keys,
    tests::{
        accept_test_terminal_generation, bootstrap_test_display, bootstrap_test_terminal_peer, destroy_test_shown,
        drag_resize::{input, reply, request, request_method, up},
        install_test_switch, install_test_terminal_peer_with_short_reply_deadline, reconnect_test_peer,
        show_test_snapshot, start_ordered_worker, test_control_peer, with_test_clipboard_workspace,
        with_test_workspace, with_test_workspace_using,
    },
};
use crate::{split::place_stage_layer, stage::Metrics};
use rex_core::input::PhysicalKey;
use serde_json::{Value, json};

mod commands;
mod key_release;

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

fn view(session: &str, revision: u64, tabs: &[&str]) -> Value {
    json!({"session_id": session, "revision": revision, "active_window_id": tabs.first(),
        "windows": tabs.iter().map(|tab| json!({"window_id": tab, "layers": []})).collect::<Vec<_>>()})
}

fn setup(ws: &mut Workspace) {
    bootstrap_test_display(ws, "shown", 1);
    show_test_snapshot(ws, view("shown", 1, &["one", "two"]));
}

fn present(ws: &mut Workspace, tab: &str, cx: &mut Context<Workspace>) -> WindowHandle<PresenterWindow> {
    ws.open_test_presenter(tab, cx).downcast().unwrap()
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

pub(super) struct OpenProbe {
    pub(super) attempts: usize,
    pub(super) fail: bool,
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

#[::core::prelude::v1::test]
fn restore_and_late_close_are_scoped_to_their_assignment() {
    with_test_workspace(module_path!(), "restore_and_late_close_are_scoped_to_their_assignment", |owner, cx| {
        let first = owner
            .update(cx, |ws, _, cx| {
                setup(ws);
                present(ws, "one", cx)
            })
            .unwrap();
        let token = first.read(cx).unwrap().token;
        first.update(cx, |presenter, window, cx| presenter.restore(window, cx)).unwrap();
        assert!(first.read(cx).is_err());
        let second = owner
            .update(cx, |ws, _, cx| {
                assert!(ws.presenter_windows.handles.is_empty());
                let second = present(ws, "one", cx);
                ws.presenter_windows.window_closed(&mut ws.presenters, token);
                assert_eq!(ws.presenter_windows.handles.len(), 1);
                second
            })
            .unwrap();
        assert_ne!(second.read(cx).unwrap().token, token);
        second.update(cx, |_, window, _| window.remove_window()).unwrap();
        assert!(owner.read(cx).unwrap().presenter_windows.handles.is_empty());
    });
}

#[::core::prelude::v1::test]
fn the_next_presenter_assignment_can_queue_only_one_close() {
    with_test_workspace(module_path!(), "the_next_presenter_assignment_can_queue_only_one_close", |owner, cx| {
        let (rt, _listener, _peer) = owner
            .update(cx, |ws, _, cx| {
                let fixture = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, view("fixture", 1, &["one"]));
                let (tx, mut rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                assert!(ws.presented_tab("one").is_none());
                present(ws, "one", cx);
                let first = ws.presented_tab("one").unwrap();
                ws.restore_presented_tab(first, cx);
                assert!(ws.presented_tab("one").is_none());
                assert!(matches!(rx.try_recv(), Ok(Ordered::PostRestoreView { token, .. }) if token == first));
                present(ws, "one", cx);
                let second = ws.presented_tab("one").unwrap();
                assert_ne!(first, second);
                ws.close_presented_tab("one", first, cx);
                assert!(rx.try_recv().is_err(), "the old assignment cannot close the new one");
                for _ in 0..4 {
                    ws.close_presented_tab("one", second, cx);
                }
                assert!(matches!(rx.try_recv(), Ok(Ordered::Close(..))));
                assert!(rx.try_recv().is_err(), "the close was already queued");
                assert_eq!(ws.presented_tab("one"), Some(second));
                assert!(ws.presented_tab_close_pending(second));
                fixture
            })
            .unwrap();
        owner.read(cx).unwrap().installed_control().unwrap().close();
        drop(rt);
    });
}

#[::core::prelude::v1::test]
fn undo_returns_a_tab_inline_even_if_no_intermediate_view_removed_it() {
    with_test_workspace(
        module_path!(),
        "undo_returns_a_tab_inline_even_if_no_intermediate_view_removed_it",
        |owner, cx| {
            let fixture = owner
                .update(cx, |ws, _, cx| {
                    let fixture = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, view("fixture", 1, &["one", "two"]));
                    ws.command(Command::ShowTabWindow(None), cx);
                    let token = ws.presented_tab("one").unwrap();
                    let (tx, mut ordered) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    ws.command(Command::CloseCurrentTab, cx);
                    assert!(matches!(ordered.try_recv(), Ok(Ordered::Close(..))));
                    assert!(ws.presented_tab_close_pending(token));
                    ws.finish_undo_close(
                        ws.navigation,
                        super::super::UndoOutcome::Restored { session: "fixture".into(), tab: Some("one".into()) },
                        cx,
                    );
                    assert!(ws.presented_tab("one").is_none());
                    assert!(ws.snapshot().window("one").is_some());
                    fixture
                })
                .unwrap();
            owner.read(cx).unwrap().installed_control().unwrap().close();
            drop(fixture);
        },
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseFailure {
    StaleConnection,
    AttachTimeout,
    Refused,
    CloseTimeout,
    ReplyLost,
}

fn ordered_close_failure(case: CloseFailure, test: &str) {
    use futures::SinkExt;
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace(module_path!(), test, move |owner, cx| {
        let (rt, mut peer, rx, ctl, token) = owner
            .update(cx, |ws, _, cx| {
                let (rt, peer) = install_test_terminal_peer_with_short_reply_deadline(ws);
                show_test_snapshot(ws, view("fixture", 1, &["one", "two"]));
                let (tx, rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                present(ws, "one", cx);
                let token = ws.presented_tab("one").unwrap();
                ws.close_presented_tab("one", token, cx);
                assert!(ws.presented_tab_close_pending(token));
                ws.ordered_tx = None;
                (rt, peer, rx, ws.installed_control().unwrap().clone(), token)
            })
            .unwrap();
        let connection = ctl.connection() + u64::from(case == CloseFailure::StaleConnection);
        let attachments = crate::attachments::Attachments::new(ctl.clone(), connection, "fixture".into());
        let messages = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let (tx, mut replies) = tokio::sync::mpsc::unbounded_channel();
                let worker = tokio::spawn(ordered_queue::run_ordered(rx, ctl.clone(), attachments, tx, 1));
                if case != CloseFailure::StaleConnection {
                    let id = request(&mut peer, "session.attach", json!({"session_id":"fixture"})).await;
                    if case != CloseFailure::AttachTimeout {
                        reply(&mut peer, id, json!({"view":view("fixture", 1, &["one", "two"])})).await;
                        let call = request_method(&mut peer, "session.close_window").await;
                        assert_eq!(call["payload"]["window_id"], "one");
                        if case == CloseFailure::Refused {
                            peer.send(Message::text(
                                json!({"type":"response", "id":call["id"],
                                "error":{"code":"refused", "message":"close refused"}})
                                .to_string(),
                            ))
                            .await
                            .unwrap();
                        } else if case == CloseFailure::ReplyLost {
                            peer.close(None).await.unwrap();
                        }
                    }
                }
                worker.await.unwrap();
                let mut messages = Vec::new();
                while let Some(msg) = replies.recv().await {
                    messages.push(msg);
                }
                messages
            })
            .await
            .expect("ordered close did not finish")
        });
        owner
            .update(cx, |ws, _, cx| {
                assert!(messages.iter().any(|msg| matches!(msg, Msg::Status(_))), "close failure should be reported");
                for msg in messages {
                    ws.on_msg(msg, cx);
                }
                assert_eq!(ws.presented_tab("one"), Some(token));
                let unanswered = matches!(case, CloseFailure::CloseTimeout | CloseFailure::ReplyLost);
                assert_eq!(ws.presented_tab_close_pending(token), unanswered, "{case:?}");
                let (tx, mut rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                ws.close_presented_tab("one", token, cx);
                assert_eq!(matches!(rx.try_recv(), Ok(Ordered::Close(..))), !unanswered, "{case:?}");
                if case == CloseFailure::CloseTimeout {
                    ws.restore_presented_tab(token, cx);
                    assert!(matches!(rx.try_recv(), Ok(Ordered::PostRestoreView { .. })));
                    ws.close_ordered("session.close_window", json!({"session_id":"fixture", "window_id":"one"}));
                    assert!(rx.try_recv().is_err(), "Restore must not allow a retry of an unanswered close");
                    assert!(ws.apply_view(view("fixture", 2, &["two"])));
                    assert!(ws.apply_view(view("fixture", 3, &["one", "two"])));
                    ws.close_ordered("session.close_window", json!({"session_id":"fixture", "window_id":"one"}));
                    assert!(matches!(rx.try_recv(), Ok(Ordered::Close(..))), "a confirmed removal settles the guard");
                }
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn refused_presented_close_can_be_requested_again() {
    ordered_close_failure(CloseFailure::Refused, "refused_presented_close_can_be_requested_again");
}

#[::core::prelude::v1::test]
fn stale_connection_does_not_keep_an_unsent_presented_close_pending() {
    ordered_close_failure(
        CloseFailure::StaleConnection,
        "stale_connection_does_not_keep_an_unsent_presented_close_pending",
    );
}

#[::core::prelude::v1::test]
fn unanswered_attach_does_not_keep_an_unsent_presented_close_pending() {
    ordered_close_failure(
        CloseFailure::AttachTimeout,
        "unanswered_attach_does_not_keep_an_unsent_presented_close_pending",
    );
}

#[::core::prelude::v1::test]
fn unanswered_presented_close_cannot_be_requested_again() {
    ordered_close_failure(CloseFailure::CloseTimeout, "unanswered_presented_close_cannot_be_requested_again");
}

#[::core::prelude::v1::test]
fn lost_presented_close_reply_keeps_the_token_pending() {
    ordered_close_failure(CloseFailure::ReplyLost, "lost_presented_close_reply_keeps_the_token_pending");
}

#[::core::prelude::v1::test]
fn close_tab_after_restore_sends_a_new_close_on_the_resumed_connection() {
    close_after_cut(true, "close_tab_after_restore_sends_a_new_close_on_the_resumed_connection");
}

#[::core::prelude::v1::test]
fn close_tab_sends_a_new_close_on_a_fresh_client() {
    close_after_cut(false, "close_tab_sends_a_new_close_on_a_fresh_client");
}

fn close_after_cut(resumed: bool, test: &str) {
    use std::time::Duration;

    with_test_workspace(module_path!(), test, move |owner, cx| {
        let (rt, listener, mut relay, ctl, token, mut replies) = owner
            .update(cx, |ws, _, cx| {
                let (rt, listener, relay) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, view("fixture", 1, &["one", "two"]));
                present(ws, "one", cx);
                let token = ws.presented_tab("one").unwrap();
                let replies = start_ordered_worker(ws, &rt);
                ws.command(Command::CloseCurrentTab, cx);
                assert!(ws.presented_tab_close_pending(token));
                (rt, listener, relay, ws.installed_control().unwrap().clone(), token, replies)
            })
            .unwrap();
        let old_epoch = ctl.connection();
        let status = rt.block_on(async {
            let id = request(&mut relay, "session.attach", json!({"session_id":"fixture"})).await;
            reply(&mut relay, id, json!({"view":view("fixture", 1, &["one", "two"])})).await;
            let close = request_method(&mut relay, "session.close_window").await;
            assert_eq!(close["payload"]["window_id"], "one");
            // Cut at the relay, without applying the close or answering it.
            drop(relay);
            tokio::time::timeout(Duration::from_secs(5), replies.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(status, Msg::Status(_)));
        owner
            .update(cx, |ws, window, cx| {
                ws.on_msg(status, cx);
                assert!(ws.presented_tab_close_pending(token));
                ws.observe_test_host_lost(window, cx);
            })
            .unwrap();

        let mut relay = rt.block_on(reconnect_test_peer(&listener, &ctl, resumed));
        let connection = ctl.connection();
        assert_ne!(connection, old_epoch);
        let close = owner
            .update(cx, |ws, window, cx| {
                let (tx, mut jobs) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                ws.on_event(rex_core::control::Event::Back { connection, resumed }, window, cx);
                assert_eq!(ws.accepted_epoch(), connection);
                accept_test_terminal_generation(ws, true);
                assert!(ws.apply_view(view("fixture", 2, &["one", "two"])));
                assert_eq!(ws.presented_tab("one"), resumed.then_some(token));
                if resumed {
                    ws.restore_presented_tab(token, cx);
                    assert!(matches!(jobs.try_recv(), Ok(Ordered::PostRestoreView { .. })));
                    ws.post_restore_view(
                        token,
                        ws.incarnation(),
                        connection,
                        "fixture".into(),
                        Some(view("fixture", 2, &["one", "two"])),
                        cx,
                    );
                }
                assert!(jobs.try_recv().is_err(), "recovery and Restore must not resend the close");
                assert_eq!(ws.main_tab_id(), Some("one"));
                assert!(ws.presented_tab("one").is_none());
                ws.command(Command::CloseCurrentTab, cx);
                let Ok(Ordered::Close(close, _)) = jobs.try_recv() else {
                    panic!("explicit Close Tab must work again")
                };
                assert!(jobs.try_recv().is_err(), "the user asked to close once");
                close
            })
            .unwrap();
        rt.block_on(async {
            let attachments = crate::attachments::Attachments::new(ctl.clone(), connection, "fixture".into());
            let (tx, mut replies) = tokio::sync::mpsc::unbounded_channel();
            let server = async {
                loop {
                    let call = super::super::tests::drag_resize::next_request(&mut relay).await;
                    let payload = match call["method"].as_str() {
                        Some("session.attach") => json!({"view":view("fixture", 2, &["one", "two"])}),
                        Some("session.close_window") => {
                            assert_eq!(
                                call["payload"],
                                json!({"session_id":"fixture", "window_id":"one", "undoable_for_secs":60})
                            );
                            reply(&mut relay, call["id"].clone(), json!({"revision":3})).await;
                            break;
                        }
                        _ => json!({}),
                    };
                    reply(&mut relay, call["id"].clone(), payload).await;
                }
            };
            let (run, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(close.run_close(&tx, &attachments), server)
            })
            .await
            .unwrap();
            assert!(!run.outcome_unknown && run.completed && replies.try_recv().is_err());
        });
        owner
            .update(cx, |ws, _, cx| {
                ws.on_msg(
                    Msg::View {
                        control_id: ws.incarnation(),
                        connection,
                        session: "fixture".into(),
                        view: view("fixture", 3, &["two"]),
                    },
                    cx,
                );
                assert!(ws.snapshot().window("one").is_none());
                assert_eq!(ws.main_tab_id(), Some("two"));
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn tab_reaches_the_close_button_on_the_presented_stage() {
    with_test_workspace(module_path!(), "tab_reaches_the_close_button_on_the_presented_stage", |owner, cx| {
        let (rt, _peer) = owner
            .update(cx, |ws, _, cx| {
                let fixture = install_test_terminal_peer_with_short_reply_deadline(ws);
                present(ws, "w1", cx);
                assert!(ws.presented_tab("w1").is_some());
                fixture
            })
            .unwrap();
        cx.update_window(owner.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        owner
            .update(cx, |ws, window, cx| {
                let event = KeyDownEvent {
                    keystroke: Keystroke::parse("tab").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                ws.surface.focus.focus(window, cx);
                ws.tab_key(false, Some(&event), window, cx);
                assert!(ws.presented_close_focus().unwrap().is_focused(window), "Tab should focus Close Tab");
                ws.tab_key(true, Some(&event), window, cx);
                assert!(ws.surface.focus.is_focused(window), "Shift+Tab should return to the stage");
                ws.tab_key(false, Some(&event), window, cx);
                ws.restore_presented_tab(ws.presented_tab("w1").unwrap(), cx);
            })
            .unwrap();
        cx.update_window(owner.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        owner
            .update(cx, |ws, window, _| {
                assert!(ws.surface.focus.is_focused(window), "Restore should return focus from Close Tab to the stage");
                ws.installed_control().unwrap().close();
            })
            .unwrap();
        drop(rt);
    });
}

#[::core::prelude::v1::test]
fn an_actual_workspace_close_retires_windows_even_when_its_entity_is_retained() {
    with_test_workspace(
        module_path!(),
        "an_actual_workspace_close_retires_windows_even_when_its_entity_is_retained",
        |owner, cx| {
            let retained = owner.entity(cx).unwrap();
            let windows = owner
                .update(cx, |ws, _, cx| {
                    setup(ws);
                    [present(ws, "one", cx), present(ws, "two", cx)]
                })
                .unwrap();
            owner.update(cx, |ws, window, cx| ws.command_in(Command::CloseWindow, window, cx)).unwrap();
            assert!(retained.read(cx).presenter_windows.handles.is_empty());
            assert!(windows.iter().all(|handle| handle.read(cx).is_err()));
        },
    );
}

#[::core::prelude::v1::test]
fn admitted_resume_view_reactivates_only_the_surviving_window() {
    with_test_clipboard_workspace(
        module_path!(),
        "admitted_resume_view_reactivates_only_the_surviving_window",
        |owner, app| {
            let ([first, second], rt, ctl, _peer) = app.update(|cx| back_fixture(owner, true, cx));
            app.update(|cx| {
                for handle in [first, second] {
                    assert!(handle.read(cx).unwrap().suspended);
                }
                owner.update(cx, |ws, _, _| assert!(ws.apply_view(view("fixture", 3, &["two"])))).unwrap();
            });
            app.run_until_parked();
            app.update(|cx| {
                assert!(first.read(cx).is_err());
                assert!(!second.read(cx).unwrap().suspended);
            });
            ctl.close();
            drop(rt);
        },
    );
}

#[::core::prelude::v1::test]
fn main_key_cannot_reach_a_tab_presented_elsewhere() {
    use futures::StreamExt;
    use rex_core::keys::RexKey;

    with_test_workspace(module_path!(), "main_key_cannot_reach_a_tab_presented_elsewhere", |owner, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("not pasted".into()));
        let (rt, mut peer) = owner
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(
                    ws,
                    json!({"session_id": "fixture", "revision": 1, "active_window_id": "one",
                        "windows": [{"window_id": "one", "focused_block_id": "pane", "layers": [{
                            "kind": "tiled", "layout": {"block_id": "pane"}, "blocks": [
                                {"block_id": "pane", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]}
                            ]
                        }]}]
                    }),
                );
                present(ws, "one", cx);
                window.activate_window();
                ws.send_key_with_prefix(
                    RexKey::named("f5"),
                    &[],
                    Some(PhysicalKey { code: 71, pair_release: true }),
                    cx,
                );
                ws.release_terminal_key_code(71, Modifiers::default());
                ws.queue_pane_clipboard(true, cx);
                ws.replace_text_in_range(None, "not committed", window, cx);
                assert_eq!(ws.chosen_pane(), None);
                (rt, peer)
            })
            .unwrap();
        let received =
            rt.block_on(async { tokio::time::timeout(std::time::Duration::from_millis(250), peer.next()).await });
        assert!(received.is_err(), "main window sent input to a lent pane: {received:?}");
    });
}

#[::core::prelude::v1::test]
fn presenter_keeps_a_delayed_press_repeat_and_release_on_the_original_pane() {
    presenter_key_pair(false, "presenter_keeps_a_delayed_press_repeat_and_release_on_the_original_pane");
}

#[::core::prelude::v1::test]
fn presenter_restore_drains_held_key() {
    presenter_key_pair(true, "presenter_restore_drains_held_key");
}

fn presenter_key_pair(restore: bool, test: &str) {
    use futures::{SinkExt, StreamExt};
    use rex_core::keys::RexKey;
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace(module_path!(), test, move |owner, cx| {
        let (rt, mut peer, presenter) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let view = json!({"session_id": "fixture", "revision": 1, "active_window_id": "one",
                    "windows": ([("one", "pane"), ("two", "other")].map(|(tab, block)| json!({
                        "window_id": tab, "focused_block_id": block, "layers": [{
                            "kind": "tiled", "layout": {"block_id": block}, "blocks": [
                                {"block_id": block, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]}
                            ]
                        }]
                    })))
                });
                show_test_snapshot(ws, view);
                let mut terminal = ghostty_vt::Terminal::new(Default::default()).unwrap();
                terminal.vt_write(b"\x1b[>11u");
                ws.terminals.install_fixture("pane", rex_core::pane::Pane::for_terminal(terminal).unwrap());
                (rt, peer, present(ws, "one", cx))
            })
            .unwrap();
        presenter.update(cx, |_, window, _| window.activate_window()).unwrap();
        let key = |cx: &mut App, action| {
            presenter
                .update(cx, |this, _, cx| {
                    let target = this.input_target(cx).expect("admitted presenter input target");
                    let position = PhysicalKey { code: 71, pair_release: action == "press" };
                    this.owner
                        .update(cx, |ws, cx| {
                            assert!(ws.reports_key_releases(&target.block));
                            ws.send_surface_key(
                                &mut this.held,
                                Some(target),
                                RexKey { action, ..RexKey::named("f5") },
                                &[],
                                Some(position),
                                cx,
                            );
                        })
                        .unwrap();
                })
                .unwrap();
        };
        let read_key = |peer: &mut crate::workspace::tests::TestPeer, action: &str| {
            let message = rt
                .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(2), peer.next()).await })
                .unwrap_or_else(|_| panic!("missing {action}"))
                .unwrap()
                .unwrap();
            let wire: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
            assert_eq!(wire["method"], "client.key");
            assert_eq!(wire["payload"]["block_id"], "pane");
            assert_eq!(wire["payload"]["key"]["action"], action);
            wire
        };
        let reply = |peer: &mut crate::workspace::tests::TestPeer, request: Value| {
            rt.block_on(
                peer.send(Message::text(
                    json!({"type":"response", "id": request["id"],
                "seq":0, "payload":{"handled":false}})
                    .to_string(),
                )),
            )
            .unwrap();
        };
        key(cx, "press");
        let press = read_key(&mut peer, "press");
        owner
            .update(cx, |ws, _, _| {
                let mut view = ws.snapshot().raw().clone();
                view["active_window_id"] = json!("two");
                view["revision"] = json!(2);
                show_test_snapshot(ws, view);
            })
            .unwrap();
        key(cx, "repeat");
        presenter
            .update(cx, |this, window, cx| {
                if restore {
                    this.restore(window, cx);
                } else {
                    terminal_keys::TEST_UP.set(Some((71, Modifiers::default())));
                    this.key_up(&KeyUpEvent { keystroke: Keystroke::parse("f5").unwrap() }, window, cx);
                    terminal_keys::TEST_UP.set(None);
                }
            })
            .unwrap();
        reply(&mut peer, press);
        let repeat = read_key(&mut peer, "repeat");
        reply(&mut peer, repeat);
        let release = read_key(&mut peer, "release");
        reply(&mut peer, release);
        assert!(
            rt.block_on(async { tokio::time::timeout(std::time::Duration::from_millis(100), peer.next()).await })
                .is_err()
        );
    });
}

fn main_tab_view(revision: u64, active: &str, tabs: &[&str]) -> Value {
    json!({"session_id": "fixture", "revision": revision, "active_window_id": active,
        "windows": tabs.iter().map(|tab| {
            let block = format!("{tab}-pane");
            json!({"window_id": tab, "focused_block_id": block, "layers": [{
                "kind": "tiled", "layout": {"block_id": block}, "blocks": [
                    {"block_id": block, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]}
                ]
            }]})
        }).collect::<Vec<_>>()
    })
}

#[::core::prelude::v1::test]
fn presenter_zoom_shortcut_names_its_pane() {
    with_test_clipboard_workspace(module_path!(), "presenter_zoom_shortcut_names_its_pane", |owner, app| {
        let (rt, mut peer, presenter) = app.update(|cx| {
            owner
                .update(cx, |ws, _, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented"]));
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":"pane.zoom"}]}));
                    let _ = start_ordered_worker(ws, &rt);
                    (rt, peer, present(ws, "presented", cx))
                })
                .unwrap()
        });
        app.update(|cx| presenter.update(cx, |_, window, _| window.activate_window()).unwrap());
        app.run_until_parked();
        app.update(|cx| {
            presenter
                .update(cx, |this, window, cx| {
                    assert!(window.is_window_active());
                    assert!(this.focus.is_focused(window));
                    this.key_down(&binding_press(), window, cx);
                })
                .unwrap()
        });
        let request = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(request["method"], "session.zoom_block", "{request}");
        assert_eq!(request["payload"]["block_id"], "presented-pane");
    });
}

fn split_main_tab(view: &mut Value) {
    let layer = &mut view["windows"][0]["layers"][0];
    layer["blocks"].as_array_mut().unwrap().push(json!({
        "block_id":"next", "flavor":"com.superlogical.terminal.shell", "ui":["terminal"]
    }));
    layer["layout"] = json!({"split": {
        "direction":"horizontal", "ratio":0.5,
        "before":{"block_id":"main-pane"}, "after":{"block_id":"next"},
    }});
}

#[::core::prelude::v1::test]
fn held_peer_view_cannot_redirect_main_window_relative_focus() {
    for command in [Command::Focus("right"), Command::CyclePane(true), Command::CyclePane(false)] {
        with_test_workspace(
            module_path!(),
            "held_peer_view_cannot_redirect_main_window_relative_focus",
            |owner, cx| {
                let (rt, mut peer) = owner
                    .update(cx, |ws, window, cx| {
                        let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                        let mut view = main_tab_view(1, "main", &["main", "presented", "peer"]);
                        split_main_tab(&mut view);
                        ws.surface.stage_area = Bounds::new(point(px(0.), px(0.)), size(px(640.), px(480.)));
                        show_test_snapshot(ws, view);
                        present(ws, "presented", cx);
                        window.activate_window();
                        // The peer has made its own tab active, but its announcement is still held.
                        assert_eq!(ws.main_tab_id(), Some("main"));
                        ws.command(command, cx);
                        (rt, peer)
                    })
                    .unwrap();
                rt.block_on(next_focus_wire(
                    &mut peer,
                    r#""method":"session.focus_block","payload":{"session_id":"fixture","block_id":"next"}}"#,
                ));
            },
        );
    }
}

#[::core::prelude::v1::test]
fn presenter_history_replays_only_a_displayed_pane() {
    use crate::history::{Direction, Location, Step};

    with_test_workspace(module_path!(), "presenter_history_replays_only_a_displayed_pane", |owner, cx| {
        let (_rt, _listener, _peer) = owner
            .update(cx, |ws, window, cx| {
                let setup = bootstrap_test_terminal_peer(ws);
                let mut view = main_tab_view(1, "main", &["main", "presented", "peer"]);
                split_main_tab(&mut view);
                show_test_snapshot(ws, view);
                present(ws, "presented", cx);
                window.activate_window();
                let next = Location::new(ws.shown_id(), "main", "next");
                ws.history.note(Some(next.clone()));
                ws.history.note(Some(Location::new(ws.shown_id(), "peer", "peer-pane")));
                ws.history.note(ws.location());
                let (tx, mut rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                ws.navigate(Direction::Back);
                let Ordered::Navigate(job) = rx.try_recv().unwrap() else {
                    panic!("history needs an addressed choice")
                };
                assert_eq!(job.test_step(), &Step::Replay(next));
                assert!(!job.test_picks_fresh_origin());
                setup
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn ordinary_keys_and_relative_focus_use_server_routing() {
    for (command, expected) in [
        (
            Command::Focus("right"),
            r#""method":"session.focus_direction","payload":{"session_id":"fixture","direction":"right","wrap":true}}"#,
        ),
        (
            Command::FocusNoWrap("left"),
            r#""method":"session.focus_direction","payload":{"session_id":"fixture","direction":"left","wrap":false}}"#,
        ),
        (
            Command::CyclePane(true),
            r#""method":"session.focus_next_pane","payload":{"session_id":"fixture","wrap":true}}"#,
        ),
        (
            Command::CyclePane(false),
            r#""method":"session.focus_previous_pane","payload":{"session_id":"fixture","wrap":true}}"#,
        ),
        (
            Command::NextTab,
            r#""method":"session.focus_next_window","payload":{"session_id":"fixture","wrap":true}}"#,
        ),
        (
            Command::PrevTab,
            r#""method":"session.focus_previous_window","payload":{"session_id":"fixture","wrap":true}}"#,
        ),
    ] {
        with_test_workspace(module_path!(), "ordinary_keys_and_relative_focus_use_server_routing", move |owner, cx| {
            let (rt, mut peer) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "other"]));
                    start_ordered_worker(ws, &rt);
                    window.activate_window();
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}));
                    ws.on_key_down(&binding_press(), window, cx);
                    ws.command(command.clone(), cx);
                    if !matches!(command, Command::NextTab | Command::PrevTab) {
                        physical_text(ws, 'x', cx);
                    }
                    (rt, peer)
                })
                .unwrap();
            rt.block_on(async {
                let binding = next_request(&mut peer).await;
                assert_eq!(binding["method"], "client.key");
                assert!(binding["payload"]["block_id"].is_null());
                let focus = next_focus_wire(&mut peer, expected).await;
                answer_request(&mut peer, &focus, json!({"revision":2})).await;
                if !matches!(command, Command::NextTab | Command::PrevTab) {
                    let key = next_request(&mut peer).await;
                    assert_eq!(key["method"], "client.key");
                    assert!(key["payload"]["block_id"].is_null());
                    assert_eq!(key["payload"]["key"]["text"], "x");
                }
            });
        });
    }
}

#[::core::prelude::v1::test]
fn peer_focus_leaves_the_main_stage_and_keys_on_its_tab() {
    use futures::StreamExt;
    use rex_core::keys::RexKey;

    with_test_workspace(module_path!(), "peer_focus_leaves_the_main_stage_and_keys_on_its_tab", |owner, cx| {
        let (rt, mut peer) = owner
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "peer"]));
                present(ws, "presented", cx);
                window.activate_window();
                show_test_snapshot(ws, main_tab_view(2, "peer", &["main", "presented", "peer"]));
                ws.presenters_view_installed();
                assert_eq!(ws.stage_tab().unwrap().id(), Some("main"));
                let sessions = ws.sidebar_session_inputs();
                let crate::sidebar::SidebarSessionTabs::Loaded(tabs) = &sessions[0].status else {
                    panic!("the shown session's tabs must be available");
                };
                assert_eq!(
                    tabs.iter().filter(|t| t.is_active).map(|t| t.window_id.as_str()).collect::<Vec<_>>(),
                    ["main"]
                );
                ws.send_key(RexKey::typed('m'), cx);
                (rt, peer)
            })
            .unwrap();
        let message = rt
            .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(2), peer.next()).await })
            .expect("main tab key")
            .unwrap()
            .unwrap();
        let wire: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
        assert_eq!(wire["method"], "client.key");
        assert_eq!(wire["payload"]["block_id"], "main-pane");
    });
}

#[::core::prelude::v1::test]
fn clicking_the_presenter_orders_focus_without_changing_main() {
    click_orders_focus("clicking_the_presenter_orders_focus_without_changing_main", false);
}

#[::core::prelude::v1::test]
fn clicking_a_split_float_orders_focus_without_changing_main() {
    click_orders_focus("clicking_a_split_float_orders_focus_without_changing_main", true);
}

fn click_orders_focus(name: &str, floating: bool) {
    use rex_core::keys::RexKey;

    with_test_workspace(module_path!(), name, move |owner, cx| {
        let (rt, mut peer, presenter, snapshot, mut jobs) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let mut snapshot = main_tab_view(1, "main", &["presented", "main", "peer"]);
                split_main_tab(&mut snapshot);
                snapshot["windows"][0]["layers"][0]["layout"]["split"]["before"]["block_id"] = json!("presented-pane");
                show_test_snapshot(ws, snapshot.clone());
                let (tx, jobs) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let presenter = if floating {
                    snapshot["windows"][0]["layers"][0]["kind"] = json!("floating");
                    snapshot["windows"][0]["layers"][0]["layer_id"] = json!("split-float");
                    show_test_snapshot(ws, snapshot.clone());
                    let scope = Scope::Layer { tab: "presented".into(), layer: "split-float".into() };
                    ws.open_test_presenter_scope(scope, cx).downcast().unwrap()
                } else {
                    present(ws, "presented", cx)
                };
                (rt, peer, presenter, snapshot, jobs)
            })
            .unwrap();
        let key = SurfaceKey::Presenter(presenter.read(cx).unwrap().token);
        owner
            .update(cx, |ws, _, cx| {
                ws.with_surface(key, |ws| ws.focus_pane("next", cx)).unwrap();
            })
            .unwrap();
        let Ordered::Focus { method, payload, completed: Some(focus), .. } = jobs.try_recv().unwrap() else {
            panic!("the click did not enqueue a pane choice");
        };
        assert_eq!(method, "session.focus_block");
        assert_eq!(payload["block_id"], "next");
        let write = |cx: &mut App, letter| {
            presenter
                .update(cx, |this, _, cx| {
                    let target = this.input_target(cx);
                    let _ = this.owner.update(cx, |ws, cx| {
                        ws.send_surface_key(&mut this.held, target, RexKey::typed(letter), &[], None, cx);
                    });
                })
                .unwrap()
        };
        write(cx, 'x');
        rt.block_on(no_input(&mut peer));
        focus.finish_revision(Ok(Some(2)));
        owner
            .update(cx, |ws, _, cx| {
                let mut chosen = snapshot.clone();
                chosen["revision"] = json!(2);
                chosen["active_window_id"] = json!("presented");
                chosen["windows"][0]["focused_block_id"] = json!("next");
                show_test_snapshot(ws, chosen);
                ws.presenters_view_installed();
                assert_eq!(ws.main_tab_id(), Some("main"));
                ws.send_key(RexKey::typed('m'), cx);
            })
            .unwrap();
        let main = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(main["payload"]["block_id"], "main-pane");
        assert_eq!(presenter.read(cx).unwrap().input_target(cx).unwrap().block, "next");
        write(cx, 'p');
        let key = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(key["payload"]["block_id"], "next");
        if floating {
            owner
                .update(cx, |ws, _, _| {
                    let mut peer_choice = snapshot;
                    peer_choice["revision"] = json!(3);
                    peer_choice["active_window_id"] = json!("presented");
                    peer_choice["windows"][0]["focused_block_id"] = json!("presented-pane");
                    show_test_snapshot(ws, peer_choice);
                    ws.presenters_view_installed();
                })
                .unwrap();
            write(cx, 'q');
            let key = rt.block_on(next_routing_request(&mut peer));
            assert_eq!(key["payload"]["block_id"], "next", "peer focus cannot replace a proved layer choice");
        }
    });
}

#[::core::prelude::v1::test]
fn presenter_resume_revalidates_the_clicked_pane() {
    presenter_resume_pane(true, "presenter_resume_revalidates_the_clicked_pane");
}

#[::core::prelude::v1::test]
fn presenter_resume_requires_a_new_selection_if_rex_focused_another_pane() {
    presenter_resume_pane(false, "presenter_resume_requires_a_new_selection_if_rex_focused_another_pane");
}

fn presenter_resume_pane(matching: bool, test: &str) {
    with_test_workspace(module_path!(), test, move |owner, cx| {
        let (rt, listener, peer, ctl, presenter, mut chosen) = owner
            .update(cx, |ws, _, cx| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                let mut view = main_tab_view(1, "main", &["presented", "main"]);
                split_main_tab(&mut view);
                view["windows"][0]["layers"][0]["layout"]["split"]["before"]["block_id"] = json!("presented-pane");
                show_test_snapshot(ws, view.clone());
                let (tx, mut jobs) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let presenter = present(ws, "presented", cx);
                ws.with_surface(SurfaceKey::Presenter(ws.presented_tab("presented").unwrap()), |ws| {
                    ws.focus_pane("next", cx)
                });
                let Ordered::Focus { completed: Some(focus), .. } = jobs.try_recv().unwrap() else {
                    panic!("missing click")
                };
                focus.finish_revision(Ok(Some(2)));
                view["revision"] = json!(2);
                view["windows"][0]["focused_block_id"] = json!("next");
                assert!(ws.apply_view(view.clone()));
                (rt, listener, peer, ws.installed_control().unwrap().clone(), presenter, view)
            })
            .unwrap();
        assert_eq!(presenter.read(cx).unwrap().input_target(cx).unwrap().block, "next");
        owner.update(cx, |ws, window, cx| ws.observe_test_host_lost(window, cx)).unwrap();
        drop(peer);
        let mut peer = rt.block_on(reconnect_test_peer(&listener, &ctl, true));
        owner
            .update(cx, |ws, window, cx| {
                let connection = ctl.connection();
                ws.on_event(rex_core::control::Event::Back { connection, resumed: true }, window, cx);
                assert_eq!(ws.accepted_epoch(), connection);
                accept_test_terminal_generation(ws, true);
                chosen["revision"] = json!(3);
                if !matching {
                    chosen["windows"][0]["focused_block_id"] = json!("presented-pane");
                }
                assert!(ws.apply_view(chosen.clone()));
            })
            .unwrap();
        if !matching {
            let window = presenter.read(cx).unwrap();
            let surface = window.stage.unwrap();
            assert!(window.input_target(cx).is_none());
            owner
                .update(cx, |ws, _, _| {
                    assert!(ws.surface_for(surface).unwrap().presenter_pane_focus.as_ref().unwrap().needs_reselection);
                    chosen["revision"] = json!(4);
                    chosen["windows"][0]["focused_block_id"] = json!("next");
                    assert!(ws.apply_view(chosen));
                })
                .unwrap();
            assert!(presenter.read(cx).unwrap().input_target(cx).is_none(), "later peer focus isn't a new click");
            ctl.close();
            return;
        }
        presenter
            .update(cx, |this, _, cx| {
                let target = this.input_target(cx).expect("the admitted recovery view confirms the clicked pane");
                this.owner
                    .update(cx, |ws, cx| {
                        ws.send_surface_key(
                            &mut this.held,
                            Some(target),
                            rex_core::keys::RexKey::typed('r'),
                            &[],
                            None,
                            cx,
                        );
                    })
                    .unwrap();
            })
            .unwrap();
        let key = rt.block_on(async {
            loop {
                let call = next_routing_request(&mut peer).await;
                if call["method"] == "client.key" {
                    break call;
                }
                answer_request(&mut peer, &call, json!({})).await;
            }
        });
        assert_eq!(key["payload"]["block_id"], "next");
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn a_same_tab_peer_choice_cannot_retarget_a_presenter_click() {
    peer_cannot_retarget_click("a_same_tab_peer_choice_cannot_retarget_a_presenter_click", false);
}

#[::core::prelude::v1::test]
fn a_same_tab_peer_choice_cannot_retarget_a_layer_click() {
    peer_cannot_retarget_click("a_same_tab_peer_choice_cannot_retarget_a_layer_click", true);
}

fn peer_cannot_retarget_click(name: &str, floating: bool) {
    with_test_workspace(module_path!(), name, move |owner, cx| {
        let (presenter, snapshot, mut jobs, _fixture) = owner
            .update(cx, |ws, _, cx| {
                let fixture = bootstrap_test_terminal_peer(ws);
                let mut snapshot = main_tab_view(1, "main", &["presented", "main"]);
                split_main_tab(&mut snapshot);
                snapshot["windows"][0]["layers"][0]["layout"]["split"]["before"]["block_id"] = json!("presented-pane");
                show_test_snapshot(ws, snapshot.clone());
                let (tx, jobs) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let presenter = if floating {
                    snapshot["windows"][0]["layers"][0]["kind"] = json!("floating");
                    snapshot["windows"][0]["layers"][0]["layer_id"] = json!("split-float");
                    show_test_snapshot(ws, snapshot.clone());
                    let scope = Scope::Layer { tab: "presented".into(), layer: "split-float".into() };
                    ws.open_test_presenter_scope(scope, cx).downcast().unwrap()
                } else {
                    present(ws, "presented", cx)
                };
                (presenter, snapshot, jobs, fixture)
            })
            .unwrap();
        let key = SurfaceKey::Presenter(presenter.read(cx).unwrap().token);
        let click = |cx: &mut App, block| {
            owner.update(cx, |ws, _, cx| ws.with_surface(key, |ws| ws.focus_pane(block, cx))).unwrap();
        };
        let admit = |cx: &mut App, revision, block| {
            owner
                .update(cx, |ws, _, _| {
                    let mut view = snapshot.clone();
                    view["revision"] = json!(revision);
                    view["active_window_id"] = json!("presented");
                    view["windows"][0]["focused_block_id"] = json!(block);
                    show_test_snapshot(ws, view);
                    ws.presenters_view_installed();
                    assert_eq!(ws.main_tab_id(), Some("main"));
                })
                .unwrap();
        };
        let target = |cx: &App| {
            let presenter = presenter.read(cx).unwrap();
            owner.read(cx).unwrap().presenter_input_block(presenter.token).map(str::to_owned)
        };

        click(cx, "next");
        let Ordered::Focus { completed: Some(focus), .. } = jobs.try_recv().unwrap() else {
            panic!("expected presenter pane choice");
        };
        admit(cx, 2, "next");
        admit(cx, 3, "presented-pane");
        assert_eq!(target(cx), None);
        focus.finish_revision(Ok(Some(2)));
        assert_eq!(target(cx), None, "the peer-selected pane must not receive input");
        admit(cx, 4, "next");
        assert_eq!(target(cx), None, "later peer focus must not revive a superseded choice");

        click(cx, "next");
        let Ordered::Focus { completed: Some(focus), .. } = jobs.try_recv().unwrap() else {
            panic!("expected a new deliberate choice");
        };
        drop(focus);
        assert_eq!(target(cx), None, "a failed choice must not fall back to the focused pane");

        click(cx, "presented-pane");
        let Ordered::Focus { completed: Some(focus), .. } = jobs.try_recv().unwrap() else {
            panic!("expected a new deliberate choice");
        };
        focus.finish_revision(Ok(Some(5)));
        assert_eq!(target(cx), None);
        admit(cx, 5, "presented-pane");
        assert_eq!(target(cx).as_deref(), Some("presented-pane"));
    });
}

#[::core::prelude::v1::test]
fn checked_pointer_write_does_not_follow_a_reconnected_socket() {
    use super::super::tests::reconnect_test_peer;

    with_test_workspace(module_path!(), "checked_pointer_write_does_not_follow_a_reconnected_socket", |owner, cx| {
        let (rt, listener, mut peer, ctl, target) = owner
            .update(cx, |ws, _, cx| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented"]));
                let presenter = present(ws, "presented", cx);
                let token = presenter.read(cx).unwrap().token;
                let target = ws.surface_target(Presenter::Window(token), "presented-pane").unwrap();
                let ctl = ws.installed_control().unwrap().clone();
                let terminal = ghostty_vt::Terminal::new(Default::default()).unwrap();
                ws.terminals.install_fixture(&target.block, rex_core::pane::Pane::for_terminal(terminal).unwrap());
                ws.write_addressed_pointer_input(&target, b"before");
                (rt, listener, peer, ctl, target)
            })
            .unwrap();
        let wire = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(wire["payload"]["block_id"], target.block);
        assert_eq!(wire["payload"]["args"]["data"], "before");
        rt.block_on(answer_request(&mut peer, &wire, json!({})));
        drop(peer);
        let mut peer = rt.block_on(reconnect_test_peer(&listener, &ctl, true));
        assert_ne!(ctl.connection(), target.connection);
        owner.update(cx, |ws, _, _| ws.write_addressed_pointer_input(&target, b"stale")).unwrap();
        rt.block_on(no_input(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn restore_fence_allows_only_the_release_of_the_press_already_sent() {
    use rex_core::keys::RexKey;

    with_test_workspace(
        module_path!(),
        "restore_fence_allows_only_the_release_of_the_press_already_sent",
        |owner, cx| {
            let (rt, mut peer, token, mut jobs) = owner
                .update(cx, |ws, _, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "peer"]));
                    let (tx, jobs) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    let mut term = ghostty_vt::Terminal::new(Default::default()).unwrap();
                    term.vt_write(b"\x1b[>11u");
                    ws.terminals.install_fixture("main-pane", rex_core::pane::Pane::for_terminal(term).unwrap());
                    present(ws, "presented", cx);
                    ws.send_key_with_prefix(
                        RexKey::named("f5"),
                        &[],
                        Some(PhysicalKey { code: 71, pair_release: true }),
                        cx,
                    );
                    (rt, peer, ws.presented_tab("presented").unwrap(), jobs)
                })
                .unwrap();
            let press = rt.block_on(next_request(&mut peer));
            assert_eq!(press["payload"]["block_id"], "main-pane");
            assert_eq!(press["payload"]["key"]["action"], "press");
            rt.block_on(answer_request(&mut peer, &press, json!({"handled":false})));
            owner
                .update(cx, |ws, _, cx| {
                    ws.restore_presented_tab(token, cx);
                    assert!(ws.post_restore.is_some());
                    ws.send_key_with_prefix(
                        RexKey::named("f6"),
                        &[],
                        Some(PhysicalKey { code: 72, pair_release: true }),
                        cx,
                    );
                    ws.release_terminal_key_code(72, Modifiers::default());
                    ws.release_terminal_key_code(71, Modifiers::default());
                })
                .unwrap();
            assert!(matches!(jobs.try_recv(), Ok(Ordered::PostRestoreView { .. })));
            let release = rt.block_on(next_request(&mut peer));
            assert_eq!(release["payload"]["block_id"], "main-pane");
            assert_eq!(release["payload"]["key"]["action"], "release");
            assert_eq!(release["payload"]["key"]["key"], "f5");
            rt.block_on(no_input(&mut peer));
        },
    );
}

#[::core::prelude::v1::test]
fn outcomes_follow_the_active_surface_not_server_focus() {
    with_test_workspace(module_path!(), "outcomes_follow_the_active_surface_not_server_focus", |owner, cx| {
        owner
            .update(cx, |ws, _, cx| {
                bootstrap_test_display(ws, "fixture", 1);
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "peer"]));
                let presenter = present(ws, "presented", cx);
                let token = ws.presented_tab("presented").unwrap();
                let key = SurfaceKey::Presenter(token);
                assert_eq!(ws.surface.key, SurfaceKey::Main);
                ws.surface.window_active = false;
                ws.with_surface(key, |ws| ws.surface.window_active = true).unwrap();
                for block in ["main-pane", "presented-pane", "peer-pane"] {
                    ws.activity.apply("fixture", block, "program_status_changed", &json!({
                    "id": "", "reason": "report", "record": {"state": "done", "updated_at": "2026-01-01T00:00:00Z"},
                })).unwrap();
                }
                ws.take_unseen();
                assert!(ws.attention.seen("fixture", "presented-pane").is_some());
                assert!(ws.attention.seen("fixture", "main-pane").is_none());
                assert!(ws.attention.seen("fixture", "peer-pane").is_none());
                assert_eq!(ws.main_tab_id(), Some("main"));
                assert_eq!(ws.attention_front(), Some((Presenter::Window(token), "presented")));
                assert_eq!(presenter.window_id(), ws.parked_surfaces[&key].window_handle.window_id());
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn the_main_tab_falls_back_once_then_follows_server_after_restore() {
    with_test_workspace(
        module_path!(),
        "the_main_tab_falls_back_once_then_follows_server_after_restore",
        |owner, cx| {
            let presenter = owner
                .update(cx, |ws, _, cx| {
                    bootstrap_test_display(ws, "fixture", 1);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "peer"]));
                    let presenter = present(ws, "presented", cx);
                    show_test_snapshot(ws, main_tab_view(2, "peer", &["presented", "peer"]));
                    ws.presenters_view_installed();
                    assert_eq!(ws.stage_tab().unwrap().id(), Some("peer"));
                    show_test_snapshot(ws, main_tab_view(3, "presented", &["presented", "peer"]));
                    ws.presenters_view_installed();
                    assert_eq!(ws.stage_tab().unwrap().id(), Some("peer"));
                    presenter
                })
                .unwrap();
            presenter.update(cx, |this, window, cx| this.restore(window, cx)).unwrap();
            assert_eq!(owner.read(cx).unwrap().stage_tab().unwrap().id(), Some("presented"));
        },
    );
}

#[::core::prelude::v1::test]
fn an_unanswered_relative_focus_does_not_send_a_main_window_key() {
    use futures::StreamExt;
    use rex_core::keys::RexKey;

    with_test_workspace(module_path!(), "an_unanswered_relative_focus_does_not_send_a_main_window_key", |owner, cx| {
        let (rt, mut peer) = owner
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "peer"]));
                present(ws, "presented", cx);
                window.activate_window();
                let mut split = main_tab_view(1, "main", &["main", "presented", "peer"]);
                split_main_tab(&mut split);
                ws.surface.stage_area = Bounds::new(point(px(0.), px(0.)), size(px(640.), px(480.)));
                show_test_snapshot(ws, split);
                ws.command(Command::Focus("right"), cx);
                assert!(ws.pending_pane_focus().is_some());
                // An admitted peer view doesn't answer the outstanding relative focus request.
                let mut held_peer_tab = main_tab_view(2, "peer", &["main", "presented", "peer"]);
                split_main_tab(&mut held_peer_tab);
                show_test_snapshot(ws, held_peer_tab);
                ws.presenters_view_installed();
                ws.send_key(RexKey::typed('m'), cx);
                (rt, peer)
            })
            .unwrap();
        let message = rt
            .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(2), peer.next()).await })
            .expect("relative focus request")
            .unwrap()
            .unwrap();
        let wire: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
        assert_eq!(wire["method"], "session.focus_block");
        assert_eq!(wire["payload"]["block_id"], "next");
        assert!(
            rt.block_on(async { tokio::time::timeout(std::time::Duration::from_millis(200), peer.next()).await })
                .is_err()
        );
    });
}

async fn next_request(peer: &mut super::super::tests::TestPeer) -> Value {
    use futures::StreamExt;
    let message = tokio::time::timeout(std::time::Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
    serde_json::from_str(&message.into_text().unwrap()).unwrap()
}

async fn next_focus_wire(peer: &mut super::super::tests::TestPeer, expected: &str) -> Value {
    use futures::StreamExt;
    let message = tokio::time::timeout(std::time::Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
    super::super::tests::assert_focus_wire(&message.into_text().unwrap(), expected)
}

async fn answer_request(peer: &mut super::super::tests::TestPeer, request: &Value, payload: Value) {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    peer.send(Message::text(json!({"type":"response", "id":request["id"], "seq":0, "payload":payload}).to_string()))
        .await
        .unwrap();
}

async fn next_routing_request(peer: &mut super::super::tests::TestPeer) -> Value {
    loop {
        let request = next_request(peer).await;
        if request["method"] != "data.connect" {
            return request;
        }
        answer_request(peer, &request, json!({})).await;
    }
}

async fn no_input(peer: &mut super::super::tests::TestPeer) {
    let result = tokio::time::timeout(std::time::Duration::from_millis(100), next_routing_request(peer)).await;
    assert!(result.is_err(), "unexpected input: {result:?}");
}

#[::core::prelude::v1::test]
fn review_focus_anything_pane_selects_its_tab_and_waits_for_the_view() {
    use rex_core::keys::RexKey;
    let tabs = &["main", "presented", "other"];
    with_test_workspace(
        module_path!(),
        "review_focus_anything_pane_selects_its_tab_and_waits_for_the_view",
        |owner, cx| {
            let (rt, mut peer) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", tabs));
                    present(ws, "presented", cx);
                    window.activate_window();
                    ws.go_to_place(ws.shown_id().to_owned(), crate::anything::Aim::Pane("other-pane".into()), cx);
                    assert_eq!(ws.stage_tab().unwrap().id(), Some("other"));
                    ws.send_key(RexKey::typed('x'), cx);
                    (rt, peer)
                })
                .unwrap();
            rt.block_on(async {
                let focus = next_request(&mut peer).await;
                assert_eq!(focus["method"], "session.focus_block");
                assert_eq!(focus["payload"]["block_id"], "other-pane");
                no_input(&mut peer).await;
                answer_request(&mut peer, &focus, json!({"revision":3})).await;
                no_input(&mut peer).await;
            });
            owner
                .update(cx, |ws, _, cx| {
                    assert!(ws.apply_view(main_tab_view(3, "other", tabs)));
                    ws.send_key(RexKey::typed('y'), cx);
                })
                .unwrap();
            let key = rt.block_on(next_request(&mut peer));
            assert_eq!(key["method"], "client.key");
            assert_eq!(key["payload"]["block_id"], "other-pane");
        },
    );
}

#[::core::prelude::v1::test]
fn review_focus_server_binding_waits_for_the_admitted_view() {
    binding_waits_for_view("review_focus_server_binding_waits_for_the_admitted_view", false);
}

#[::core::prelude::v1::test]
fn review_focus_forwarded_lua_key_waits_for_the_admitted_view() {
    binding_waits_for_view("review_focus_forwarded_lua_key_waits_for_the_admitted_view", true);
}

fn binding_waits_for_view(name: &str, forwarded: bool) {
    use rex_core::keys::RexKey;
    let tabs = &["main", "presented", "other"];
    with_test_workspace(module_path!(), name, move |owner, cx| {
        let (rt, mut peer, mut replies, mut changed) = owner
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let mut changed = main_tab_view(2, "main", tabs);
                changed["windows"][0]["layers"][0]["blocks"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"block_id":"next", "flavor":"com.superlogical.terminal.shell", "ui":["terminal"]}));
                changed["windows"][0]["layers"][0]["layout"] = json!({"split": {
                    "direction":"horizontal", "ratio":0.5,
                    "before":{"block_id":"main-pane"}, "after":{"block_id":"next"},
                }});
                let mut initial = changed.clone();
                initial["revision"] = json!(1);
                show_test_snapshot(ws, initial);
                changed["windows"][0]["focused_block_id"] = json!("next");
                present(ws, "presented", cx);
                window.activate_window();
                let (tx, rx) = crate::workspace::ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let (reply, replies) = tokio::sync::mpsc::unbounded_channel();
                rt.spawn(crate::workspace::ordered_queue::run_ordered(
                    rx,
                    ws.installed_control().unwrap().clone(),
                    ws.attachments.clone().unwrap(),
                    reply,
                    ws.incarnation(),
                ));
                if forwarded {
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}));
                    let key = KeyDownEvent {
                        keystroke: gpui_kit::Keystroke::parse("alt-f6").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    };
                    ws.on_key_down(&key, window, cx);
                } else {
                    ws.run_action(
                        "fixture.next",
                        None,
                        crate::workspace::script_actions::ActionOrigin::Key(None),
                        false,
                        window,
                        cx,
                    );
                }
                (rt, peer, replies, changed)
            })
            .unwrap();
        if forwarded {
            release_binding(owner, cx, &rt, &mut replies);
        }
        let action = rt.block_on(next_request(&mut peer));
        assert_eq!(action["method"], if forwarded { "client.key" } else { "client.action" });
        assert_eq!(action["payload"]["block_id"], "main-pane");
        owner.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('w'), cx)).unwrap();
        rt.block_on(no_input(&mut peer));
        let read = rt.block_on(async {
            answer_request(&mut peer, &action, json!({"client_actions":[], "handled":true})).await;
            let read = next_request(&mut peer).await;
            assert_eq!(read["method"], "session.view");
            read
        });
        owner.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('x'), cx)).unwrap();
        rt.block_on(no_input(&mut peer));
        rt.block_on(answer_request(&mut peer, &read, changed.take()));
        loop {
            let msg = rt.block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(2), replies.recv()).await.unwrap().unwrap()
            });
            let view = matches!(msg, crate::workspace::Msg::View { .. });
            owner.update(cx, |ws, _, cx| ws.on_msg(msg, cx)).unwrap();
            if view {
                break;
            }
        }
        owner.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('y'), cx)).unwrap();
        let key = rt.block_on(async {
            loop {
                let request = next_request(&mut peer).await;
                if request["method"] != "data.connect" {
                    break request;
                }
                answer_request(&mut peer, &request, json!({})).await;
            }
        });
        assert_eq!(key["method"], "client.key");
        assert_eq!(key["payload"]["block_id"], "next");
    });
}

fn physical_text(ws: &mut Workspace, text: char, cx: &mut Context<Workspace>) {
    ws.send_key_with_prefix(
        rex_core::keys::RexKey::typed(text),
        &[],
        Some(PhysicalKey { code: 53, pair_release: true }),
        cx,
    );
}

#[::core::prelude::v1::test]
fn named_lua_without_presenter_does_not_hold_the_next_key_for_its_reply() {
    with_test_workspace(
        module_path!(),
        "named_lua_without_presenter_does_not_hold_the_next_key_for_its_reply",
        |owner, cx| {
            let (rt, mut peer, _replies) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "other"]));
                    let replies = start_ordered_worker(ws, &rt);
                    ws.take_keymap(&json!({
                        "bindings":[{"keys":["alt+f6"],"action":"fixture_next"}],
                        "actions":[{"name":"fixture_next","kind":"lua"}],
                    }));
                    ws.on_key_down(&binding_press(), window, cx);
                    (rt, peer, replies)
                })
                .unwrap();
            let action = rt.block_on(next_request(&mut peer));
            assert_eq!(action["method"], "client.action");
            assert_eq!(action["payload"]["action"], "fixture_next");
            assert_eq!(action["payload"]["block_id"], "main-pane");
            // Rex has moved focus, but neither its action reply nor the new view has reached the GUI.
            owner.update(cx, |ws, _, cx| physical_text(ws, 'x', cx)).unwrap();
            rt.block_on(async {
                let key = next_request(&mut peer).await;
                assert_eq!(key["method"], "client.key");
                assert!(key["payload"]["block_id"].is_null(), "Rex must route x to the new focus: {key}");
                assert_eq!(key["payload"]["key"]["text"], "x");
                answer_request(&mut peer, &action, json!({"client_actions":[]})).await;
                answer_request(&mut peer, &key, json!({"handled":false})).await;
                no_input(&mut peer).await;
            });
        },
    );
}

fn queued_focus_across_presenter_open(open: bool, name: &str) {
    with_test_workspace(module_path!(), name, move |owner, cx| {
        let (tx, mut reports) = tokio::sync::mpsc::unbounded_channel();
        let (rt, mut peer, _replies) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                ws.input = Some(rex_core::input::TerminalInput::new(
                    ws.installed_control().unwrap().clone(),
                    rt.handle().clone(),
                    move |msg| {
                        tx.send(msg).unwrap();
                    },
                ));
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "other"]));
                let replies = start_ordered_worker(ws, &rt);
                ws.command(Command::NewFloat, cx);
                (rt, peer, replies)
            })
            .unwrap();
        let create = rt.block_on(async {
            let cwd = next_routing_request(&mut peer).await;
            assert!(cwd["method"].as_str().unwrap().ends_with(".process"), "{cwd}");
            answer_request(&mut peer, &cwd, json!({})).await;
            let create = next_routing_request(&mut peer).await;
            assert_eq!(create["method"], "session.new_layer");
            assert!(create["payload"]["window_id"].is_null());
            create
        });
        owner
            .update(cx, |ws, _, cx| {
                physical_text(ws, 'x', cx);
                ws.command(Command::Focus("right"), cx);
                if open {
                    present(ws, "presented", cx);
                }
                ws.call_ordered("fixture.barrier", json!({}));
            })
            .unwrap();
        rt.block_on(async {
            answer_request(&mut peer, &create, json!({"layer_id":"float", "block_ids":["new"], "revision":2})).await;
            if !open {
                let key = next_routing_request(&mut peer).await;
                assert_eq!(key["method"], "client.key");
                assert_eq!(key["payload"]["key"]["text"], "x");
                assert!(key["payload"]["block_id"].is_null());
                answer_request(&mut peer, &key, json!({})).await;
                let focus = next_routing_request(&mut peer).await;
                assert_eq!(focus["method"], "session.focus_direction");
                answer_request(&mut peer, &focus, json!({"revision":3})).await;
            }
            let next = next_routing_request(&mut peer).await;
            assert_eq!(next["method"], "fixture.barrier", "stale intent went to Rex: {next}");
            if open {
                assert!(reports.try_recv().unwrap().contains("Queued input"));
            }
            assert!(reports.try_recv().is_err());
        });
    });
}

#[::core::prelude::v1::test]
fn presenter_open_drops_queued_focus_key_and_relative_focus() {
    queued_focus_across_presenter_open(true, "presenter_open_drops_queued_focus_key_and_relative_focus");
}

#[::core::prelude::v1::test]
fn without_a_surface_transition_queued_input_and_focus_keep_their_order() {
    queued_focus_across_presenter_open(false, "without_a_surface_transition_queued_input_and_focus_keep_their_order");
}

#[::core::prelude::v1::test]
fn presenter_open_fences_creation_after_its_cwd_read() {
    with_test_workspace(module_path!(), "presenter_open_fences_creation_after_its_cwd_read", |owner, cx| {
        let (rt, mut peer, _replies) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "other"]));
                let replies = start_ordered_worker(ws, &rt);
                ws.command(Command::NewFloat, cx);
                (rt, peer, replies)
            })
            .unwrap();
        let cwd = rt.block_on(next_routing_request(&mut peer));
        assert!(cwd["method"].as_str().unwrap().ends_with(".process"), "{cwd}");
        owner
            .update(cx, |ws, _, cx| {
                present(ws, "presented", cx);
                show_test_snapshot(ws, main_tab_view(2, "other", &["main", "presented", "other"]));
                ws.command(Command::Zoom, cx);
            })
            .unwrap();
        rt.block_on(async {
            answer_request(&mut peer, &cwd, json!({})).await;
            let zoom = next_routing_request(&mut peer).await;
            assert_eq!(zoom["method"], "session.zoom_block");
            assert_eq!(zoom["payload"]["block_id"], "main-pane");
        });
    });
}

#[::core::prelude::v1::test]
fn focus_relative_commands_do_not_enqueue_during_the_restore_fence() {
    with_test_workspace(
        module_path!(),
        "focus_relative_commands_do_not_enqueue_during_the_restore_fence",
        |owner, cx| {
            let (rt, mut peer, _replies) = owner
                .update(cx, |ws, _, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "other"]));
                    let replies = start_ordered_worker(ws, &rt);
                    present(ws, "presented", cx);
                    ws.restore_presented_tab(ws.presented_tab("presented").unwrap(), cx);
                    (rt, peer, replies)
                })
                .unwrap();
            let read = rt.block_on(next_routing_request(&mut peer));
            assert_eq!(read["method"], "session.view");
            owner
                .update(cx, |ws, _, cx| {
                    assert_eq!(ws.main_tab_id(), Some("main"));
                    assert!(ws.main_stage_requires_address());
                    for command in [Command::NewFloat, Command::Zoom, Command::SplitRight, Command::SplitBestFit] {
                        ws.command(command, cx);
                    }
                    ws.call_ordered("fixture.barrier", json!({}));
                })
                .unwrap();
            rt.block_on(async {
                answer_request(&mut peer, &read, main_tab_view(2, "other", &["main", "presented", "other"])).await;
                let next = next_routing_request(&mut peer).await;
                assert_eq!(next["method"], "fixture.barrier", "submitted during the fence: {next}");
            });
        },
    );
}

#[::core::prelude::v1::test]
fn restore_read_retry_admits_an_unchanged_revision_without_replaying_input() {
    with_test_workspace(
        module_path!(),
        "restore_read_retry_admits_an_unchanged_revision_without_replaying_input",
        |owner, cx| {
            let view = main_tab_view(1, "main", &["main", "presented"]);
            let (rt, mut peer, mut replies, token) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, view.clone());
                    present(ws, "presented", cx);
                    let token = ws.presented_tab("presented").unwrap();
                    let replies = start_ordered_worker(ws, &rt);
                    ws.restore_presented_tab(token, cx);
                    window.activate_window();
                    (rt, peer, replies, token)
                })
                .unwrap();
            let read = rt.block_on(next_routing_request(&mut peer));
            assert_eq!(read["method"], "session.view");
            // An unusable reply produces the same None as an unanswered read, without a wall-clock deadline.
            rt.block_on(answer_request(&mut peer, &read, json!({})));
            let mut receive = || {
                rt.block_on(async {
                    tokio::time::timeout(std::time::Duration::from_secs(2), replies.recv()).await.unwrap().unwrap()
                })
            };
            let failed = receive();
            assert!(matches!(failed, Msg::PostRestoreView { token: read_for, view: None, .. } if read_for == token));
            owner
                .update(cx, |ws, _, cx| {
                    ws.on_msg(failed, cx);
                    assert!(ws.main_window_input_pending());
                    physical_text(ws, 'x', cx);
                    // Even a newer, unordered admission cannot substitute for the ordered proof.
                    assert!(ws.apply_view(main_tab_view(2, "main", &["main", "presented"])));
                    assert!(ws.main_window_input_pending());
                })
                .unwrap();
            let retry = rt.block_on(next_routing_request(&mut peer));
            assert_eq!(retry["method"], "session.view");
            assert_eq!(retry["payload"], read["payload"]);
            rt.block_on(answer_request(&mut peer, &retry, main_tab_view(2, "main", &["main", "presented"])));
            let recovered = receive();
            assert!(
                matches!(recovered, Msg::PostRestoreView { token: read_for, view: Some(_), .. } if read_for == token)
            );
            owner
                .update(cx, |ws, _, cx| {
                    ws.on_msg(recovered, cx);
                    assert!(!ws.main_window_input_pending());
                    physical_text(ws, 'y', cx);
                })
                .unwrap();
            rt.block_on(async {
                let key = next_routing_request(&mut peer).await;
                assert_eq!(key["method"], "client.key");
                assert_eq!(key["payload"]["key"]["text"], "y");
                answer_request(&mut peer, &key, json!({"handled":false})).await;
                no_input(&mut peer).await;
            });
        },
    );
}

#[::core::prelude::v1::test]
fn two_unusable_restore_reads_offer_refresh_without_opening_the_fence() {
    with_test_workspace(
        module_path!(),
        "two_unusable_restore_reads_offer_refresh_without_opening_the_fence",
        |owner, cx| {
            let _fixture = owner
                .update(cx, |ws, _, cx| {
                    let fixture = bootstrap_test_terminal_peer(ws);
                    let view = main_tab_view(1, "main", &["main", "presented"]);
                    show_test_snapshot(ws, view.clone());
                    let (tx, mut rx) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    present(ws, "presented", cx);
                    let token = ws.presented_tab("presented").unwrap();
                    let connection = ws.accepted_epoch();
                    let control_id = ws.incarnation();
                    let session = ws.shown_id().to_owned();
                    let check_read = |read| {
                        assert!(matches!(read, Ok(Ordered::PostRestoreView {
                    token: t, connection: c, session: s
                }) if t == token && c == connection && s == session));
                    };
                    ws.restore_presented_tab(token, cx);
                    for _ in 0..2 {
                        check_read(rx.try_recv());
                        ws.post_restore_view(token, control_id, connection, session.clone(), None, cx);
                        assert!(ws.main_window_input_pending());
                    }
                    assert!(rx.try_recv().is_err(), "only one automatic retry");
                    assert_eq!(ws.post_restore.as_ref().unwrap().read, RestoreRead::NeedsRefresh);
                    assert!(ws.post_restore_notice(&ws.theme.clone(), cx).is_some());
                    ws.refresh_post_restore(token, cx);
                    ws.refresh_post_restore(token, cx);
                    check_read(rx.try_recv());
                    assert!(rx.try_recv().is_err(), "refresh is already in flight");
                    assert!(ws.main_window_input_pending());
                    ws.post_restore_view(token, control_id, connection, session, Some(view), cx);
                    assert!(!ws.main_window_input_pending());
                    assert!(ws.post_restore_notice(&ws.theme.clone(), cx).is_none());
                    fixture
                })
                .unwrap();
        },
    );
}

/// Main with presenters releases a forwarded binding only after the window checks its revision floor.
fn release_binding(
    owner: WindowHandle<Workspace>,
    cx: &mut App,
    rt: &tokio::runtime::Runtime,
    replies: &mut tokio::sync::mpsc::UnboundedReceiver<crate::workspace::Msg>,
) {
    let check = rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(2), replies.recv()).await.unwrap().unwrap()
    });
    assert!(matches!(check, crate::workspace::Msg::SubmitSurface(_)));
    owner.update(cx, |ws, _, cx| ws.on_msg(check, cx)).unwrap();
}

fn binding_press() -> KeyDownEvent {
    KeyDownEvent { keystroke: Keystroke::parse("alt-f6").unwrap(), is_held: false, prefer_character_input: false }
}

#[::core::prelude::v1::test]
fn cross_tab_forwarded_binding_does_not_block_a_fresh_key_after_restore() {
    let tabs = &["main", "presented", "other"];
    with_test_workspace(
        module_path!(),
        "cross_tab_forwarded_binding_does_not_block_a_fresh_key_after_restore",
        |owner, cx| {
            let (rt, mut peer, mut replies, presenter) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", tabs));
                    let presenter = present(ws, "presented", cx);
                    window.activate_window();
                    let replies = start_ordered_worker(ws, &rt);
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}));
                    ws.on_key_down(&binding_press(), window, cx);
                    (rt, peer, replies, presenter)
                })
                .unwrap();
            release_binding(owner, cx, &rt, &mut replies);
            let read = rt.block_on(async {
                let binding = next_request(&mut peer).await;
                assert_eq!(binding["method"], "client.key");
                assert_eq!(binding["payload"]["block_id"], "main-pane");
                answer_request(&mut peer, &binding, json!({"handled":true})).await;
                let read = next_request(&mut peer).await;
                assert_eq!(read["method"], "session.view");
                read
            });
            owner
                .update(cx, |ws, _, cx| {
                    assert_eq!(ws.main_tab_id(), Some("main"));
                    physical_text(ws, 'w', cx);
                })
                .unwrap();
            rt.block_on(no_input(&mut peer));
            presenter.update(cx, |this, window, cx| this.restore(window, cx)).unwrap();
            let fresh_read = rt.block_on(next_request(&mut peer));
            assert_eq!(fresh_read["method"], "session.view");
            owner
                .update(cx, |ws, window, cx| {
                    window.activate_window();
                    assert_eq!(ws.main_tab_id(), Some("main"));
                    physical_text(ws, 'x', cx);
                    ws.command(Command::Focus("right"), cx);
                    ws.command(Command::CyclePane(true), cx);
                })
                .unwrap();
            rt.block_on(no_input(&mut peer));
            rt.block_on(async {
                answer_request(&mut peer, &read, main_tab_view(2, "other", tabs)).await;
                answer_request(&mut peer, &fresh_read, main_tab_view(2, "other", tabs)).await;
            });
            let msg = rt.block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(2), replies.recv()).await.unwrap().unwrap()
            });
            assert!(matches!(msg, Msg::PostRestoreView { .. }));
            owner
                .update(cx, |ws, _, cx| {
                    ws.on_msg(msg, cx);
                    assert_eq!(ws.main_tab_id(), Some("other"));
                    physical_text(ws, 'y', cx);
                })
                .unwrap();
            rt.block_on(async {
                let key = next_routing_request(&mut peer).await;
                assert_eq!(key["method"], "client.key");
                assert!(key["payload"]["block_id"].is_null(), "no presenter focus order may hold this key: {key}");
                assert_eq!(key["payload"]["key"]["text"], "y");
                answer_request(&mut peer, &key, json!({"handled":false})).await;
            });
            owner
                .update(cx, |ws, _, _| {
                    assert!(ws.local_pane_focus.is_none());
                    assert!(!ws.focus_order.pending(ws.accepted_epoch()));
                    ws.call_ordered("session.list", json!({}));
                })
                .unwrap();
            rt.block_on(async {
                let next = next_routing_request(&mut peer).await;
                assert_eq!(next["method"], "session.list", "the retired proof cannot hold the queue or replay x");
                answer_request(&mut peer, &next, json!({})).await;
                no_input(&mut peer).await;
            });
        },
    );
}

#[::core::prelude::v1::test]
fn a_relative_focus_proof_ends_if_its_reply_conflicts_with_or_precedes_the_admitted_view() {
    with_test_workspace(
        module_path!(),
        "a_relative_focus_proof_ends_if_its_reply_conflicts_with_or_precedes_the_admitted_view",
        |owner, cx| {
            owner
                .update(cx, |ws, _, cx| {
                    bootstrap_test_display(ws, "fixture", 1);
                    let tabs = &["main", "presented", "other"];
                    show_test_snapshot(ws, main_tab_view(1, "main", tabs));
                    present(ws, "presented", cx);
                    for (at, revision, active) in [(2, 2, "other"), (3, 4, "main")] {
                        let proof = ws.expect_binding_focus();
                        assert!(ws.main_window_input_pending());
                        proof.finish_revision(Ok(Some(at)));
                        assert!(ws.apply_view(main_tab_view(revision, active, tabs)));
                        assert!(ws.local_pane_focus.is_none(), "unprovable focus at {at} in view {revision}");
                        assert_eq!(ws.chosen_pane(), Some("main-pane"));
                    }
                })
                .unwrap();
        },
    );
}

fn back_fixture(
    owner: WindowHandle<Workspace>,
    resumed: bool,
    app: &mut App,
) -> (
    [WindowHandle<PresenterWindow>; 2],
    tokio::runtime::Runtime,
    rex_core::control::Control,
    super::super::tests::TestPeer,
) {
    let (windows, rt, listener, peer, ctl) = owner
        .update(app, |ws, window, cx| {
            let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
            assert!(ws.apply_view(view("fixture", 1, &["one", "two"])));
            let windows = [present(ws, "one", cx), present(ws, "two", cx)];
            ws.observe_test_host_lost(window, cx);
            ws.on_view(view("fixture", 2, &["two"]));
            (windows, rt, listener, peer, ws.installed_control().unwrap().clone())
        })
        .unwrap();
    drop(peer);
    let peer = rt.block_on(reconnect_test_peer(&listener, &ctl, resumed));
    owner
        .update(app, |ws, window, cx| {
            ws.on_event(rex_core::control::Event::Back { connection: ctl.connection(), resumed }, window, cx);
            assert_eq!(ws.accepted_epoch(), ctl.connection());
            if resumed {
                assert!(!ws.apply_view(view("fixture", 1, &["two"])));
            }
        })
        .unwrap();
    (windows, rt, ctl, peer)
}

#[::core::prelude::v1::test]
fn accepted_fresh_client_retires_all_windows() {
    with_test_workspace(module_path!(), "accepted_fresh_client_retires_all_windows", |owner, cx| {
        let (windows, _rt, ctl, _peer) = back_fixture(owner, false, cx);
        assert!(windows.iter().all(|handle| handle.read(cx).is_err()));
        owner
            .update(cx, |ws, _, _| {
                accept_test_terminal_generation(ws, true);
                assert!(ws.apply_view(view("fixture", 3, &["two"])));
                assert!(ws.post_restore.is_none(), "a fresh client's admitted view must release the old input fence");
                assert_eq!(ws.tab_to_show_in_window(None), Ok("two"));
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn finishing_bootstrap_retires_windows_even_with_the_same_session_and_tab() {
    with_test_workspace(
        module_path!(),
        "finishing_bootstrap_retires_windows_even_with_the_same_session_and_tab",
        |owner, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, events, _peer) = rt.block_on(test_control_peer());
            let windows = owner
                .update(cx, |ws, _, cx| {
                    setup(ws);
                    let windows = [present(ws, "one", cx), present(ws, "two", cx)];
                    ws.rt = rt.handle().clone();
                    let connection = ctl.connection();
                    assert!(ws.finish_attached(
                        Attachment {
                            quick: None,
                            connection,
                            ctl: ctl.clone(),
                            events,
                            session_id: "shown".into(),
                            view: view("shown", 2, &["one", "two"]),
                            sessions: Vec::new(),
                            seq: 1,
                            list_at: std::time::Instant::now(),
                            instance_id: None,
                        },
                        cx
                    ));
                    // Retirement must be synchronous, before any view reconciliation message is handled.
                    assert!(ws.presenter_windows.handles.is_empty());
                    windows
                })
                .unwrap();
            assert!(windows.iter().all(|handle| handle.read(cx).is_err()));
            ctl.close();
        },
    );
}

#[::core::prelude::v1::test]
fn drop_and_destroy_paths_and_switch_retire_all_windows() {
    with_test_workspace(module_path!(), "drop_and_destroy_paths_and_switch_retire_all_windows", |owner, cx| {
        for case in ["gone", "drop", "destroyed", "probed", "switched"] {
            let (windows, _fixture) = owner
                .update(cx, |ws, window, cx| {
                    let fixture = (case == "probed").then(|| bootstrap_test_terminal_peer(ws));
                    if fixture.is_some() {
                        assert!(ws.apply_view(view("fixture", 1, &["one", "two"])));
                    } else {
                        setup(ws);
                    }
                    let windows = [present(ws, "one", cx), present(ws, "two", cx)];
                    match case {
                        "gone" => ws.observe_test_host_gone(window, cx),
                        "drop" => ws.drop_connection(window, cx),
                        "destroyed" => destroy_test_shown(ws, window, cx),
                        "probed" => {
                            assert!(ws.sessions.load(Vec::new(), 1, ws.sessions.epoch()));
                            ws.check_shown();
                            ws.on_msg(
                                Msg::Probed { connection: ws.accepted_epoch(), session: "fixture".into(), gone: true },
                                cx,
                            );
                            assert!(ws.was_destroyed());
                        }
                        "switched" => assert!(install_test_switch(ws, "other", view("other", 1, &["one"]), cx)),
                        _ => unreachable!(),
                    }
                    assert!(ws.presenter_windows.handles.is_empty());
                    (windows, fixture)
                })
                .unwrap();
            assert!(windows.iter().all(|handle| handle.read(cx).is_err()), "{case}");
        }
    });
}
