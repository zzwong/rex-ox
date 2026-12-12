use std::time::Duration;

use futures::StreamExt;
use gpui_kit::{
    App, AppContext, ClipboardItem, Context, Entity, EntityInputHandler, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent, Window,
    WindowHandle, point, px,
};
use rex_core::pane::PanePoint;
use serde_json::json;
use tokio::{runtime::Runtime, time::timeout};

use super::{
    Scope, SecondStage, SurfaceKey, Workspace, draw, draw_second, layer_scope, park, ready_pane, retire, second_stage,
    view,
};
use crate::{
    attachments::Attachments,
    header::HeaderBtn,
    settings::{CustomSchemes, HeaderMode, LinkHandling, Settings},
    workspace::{
        Command,
        keyboard::{EmptyPreedit, TypedBy},
        ordered_queue,
        tests::{
            TestPeer, install_test_terminal_peer, show_test_snapshot, with_test_clipboard_workspace,
            with_test_clipboard_workspace_configured_at, with_test_workspace,
        },
        tiled_drag::protocol::MethodCache,
    },
};

struct Stages {
    ws: Entity<Workspace>,
    second: WindowHandle<SecondStage>,
    key: SurfaceKey,
    rt: Runtime,
    peer: TestPeer,
}

impl Stages {
    fn new(main: WindowHandle<Workspace>, scope: Scope, cx: &mut App) -> Self {
        let (ws, rt, peer) = main
            .update(cx, |ws, _, cx| {
                let (rt, peer) = install_test_terminal_peer(ws);
                ws.pane_drop_methods = Some(MethodCache::test_methods(ws.incarnation(), ws.accepted_epoch()));
                show_test_snapshot(ws, view());
                ws.settings.pane_headers = HeaderMode::Always;
                for id in ["left", "right", "near", "far", "other-pane"] {
                    let mut pane = ready_pane();
                    if id == "left" {
                        pane.feed_local(b"\x1b[?1003h\x1b[?1006h");
                    } else if matches!(id, "right" | "other-pane") {
                        pane.feed_local(b"\x1b]8;;demo:fixture\x1b\\link\x1b]8;;\x1b\\");
                    }
                    ws.terminals.install_fixture(id, pane);
                    ws.terminals.install_test_follower(id);
                }
                let ctl = ws.installed_control().unwrap().clone();
                let gate = Attachments::new(ctl.clone(), ws.accepted_epoch(), ws.shown_id().into());
                let (tx, rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                rt.spawn(ordered_queue::run_ordered(rx, ctl, gate, ws.msg_tx.clone(), ws.incarnation()));
                (cx.entity(), rt, peer)
            })
            .unwrap();
        let second = second_stage(&ws, cx);
        let key = park(second, scope, cx);
        // Keep layout sizing out of the peer transcript for the input assertions.
        ws.update(cx, |ws, _| ws.terminals.set_size_presenters(Default::default()));
        second
            .update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| ws.with_surface(key, |ws| ws.surface.focus.focus(window, cx)));
            })
            .unwrap();
        draw(main, cx);
        draw_second(second, cx);
        Self { ws, second, key, rt, peer }
    }

    fn key(&self, key: &'static str, cx: &mut App) -> bool {
        cx.update_window(self.second.into(), |_, window, cx| {
            window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx)
        })
        .unwrap()
    }

    fn assert_no_request(&mut self) {
        self.rt.block_on(async {
            let next = timeout(Duration::from_millis(100), self.peer.next()).await;
            assert!(next.is_err(), "parked input reached the mock peer: {next:?}");
        });
    }

    fn gesture(&self, button: MouseButton, at: Point<Pixels>, end: Point<Pixels>, modifiers: Modifiers, cx: &mut App) {
        cx.update_window(self.second.into(), |_, window, cx| {
            for event in [
                PlatformInput::MouseMove(MouseMoveEvent { position: at, modifiers, pressed_button: None }),
                PlatformInput::MouseDown(MouseDownEvent { position: at, button, modifiers, ..Default::default() }),
                PlatformInput::MouseMove(MouseMoveEvent { position: end, modifiers, pressed_button: Some(button) }),
                PlatformInput::MouseUp(MouseUpEvent { position: end, button, modifiers, ..Default::default() }),
            ] {
                assert!(window.dispatch_event(event, cx).propagate, "parked stage consumed a pointer event");
            }
        })
        .unwrap();
    }
}

#[test]
fn parked_stage_does_not_take_text_before_or_after_retirement() {
    with_test_workspace(module_path!(), "parked_stage_does_not_take_text_before_or_after_retirement", |main, cx| {
        let mut stages = Stages::new(main, Scope::Tab("other".into()), cx);
        let live = stages.key("x", cx);
        retire(&stages.ws, stages.key, cx);
        // Deliver to the same native window before it draws again.
        let retired = stages.key("y", cx);
        stages.assert_no_request();
        assert!(!live, "the live parked stage registered a text handler");
        assert!(!retired, "a retired stage kept its text handler");
    });
}

#[test]
fn quick_preedit_keeps_its_pane_when_a_peer_changes_focus() {
    use crate::workspace::{WorkspaceRole, creation_tests::request, tests::seed_test_terminal_follower};

    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "quick_preedit_keeps_its_pane_when_a_peer_changes_focus",
        |main, app| {
            app.run_until_parked();
            let (rt, mut peer) = app.update(|cx| {
                main.update(cx, |ws, window, cx| {
                    let fixture = install_test_terminal_peer(ws);
                    ws.role = WorkspaceRole::Quick;
                    for id in ["left", "right", "near", "far", "other-pane"] {
                        seed_test_terminal_follower(ws, id);
                    }
                    assert!(window.is_window_active());
                    ws.on_view(view());
                    ws.replace_and_mark_text_in_range(None, "a", None, window, cx);
                    let mut incoming = view();
                    incoming["revision"] = json!(2);
                    incoming["active_window_id"] = json!("other");
                    incoming["windows"][0]["focused_block_id"] = json!("right");
                    ws.on_view(incoming);
                    assert_eq!(ws.stage_focused_block(), Some("right"));
                    ws.replace_text_in_range(None, "á", window, cx);
                    fixture
                })
                .unwrap()
            });
            rt.block_on(async {
                let commit = timeout(Duration::from_secs(3), request(&mut peer)).await.unwrap();
                assert_eq!(commit["method"], "client.key");
                assert_eq!(commit["payload"]["block_id"], "left");
            });
        },
    );
}

#[test]
fn view_focus_clears_parked_preedit_but_preserves_pinned_main() {
    with_test_workspace(module_path!(), "view_focus_clears_parked_preedit_but_preserves_pinned_main", |main, cx| {
        let mut incoming = view();
        incoming["windows"][1]["layers"][0] = json!({
            "layer_id": "base", "kind": "tiled", "layout": {"split": {
                "direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "other-pane"}, "after": {"block_id": "other-next"},
            }}, "blocks": [{"block_id": "other-pane"}, {"block_id": "other-next"}],
        });
        let (workspace, _peer) = main
            .update(cx, |ws, _, cx| {
                let peer = install_test_terminal_peer(ws);
                show_test_snapshot(ws, incoming.clone());
                (cx.entity(), peer)
            })
            .unwrap();
        let second = second_stage(&workspace, cx);
        let key = park(second, Scope::Tab("other".into()), cx);
        main.update(cx, |ws, window, cx| {
            ws.choose_main_tab("main");
            assert_eq!(ws.main_surface_target(cx).unwrap().block, "left");
            ws.replace_and_mark_text_in_range(None, "", None, window, cx);
            assert!(ws.surface.typed_by.is_some() && ws.surface.empty_preedit == EmptyPreedit::ComposingKey);
            ws.with_surface(key, |ws| {
                assert_eq!(ws.stage_focused_block(), Some("other-pane"));
                // Parked stages do not register a native IME handler.
                ws.surface.typed_by = Some(TypedBy::new(None, false));
                ws.surface.empty_preedit = EmptyPreedit::ComposingKey;
            })
            .unwrap();

            incoming["revision"] = json!(2);
            incoming["active_window_id"] = json!("other");
            incoming["windows"][0]["focused_block_id"] = json!("right");
            incoming["windows"][1]["focused_block_id"] = json!("other-next");
            ws.with_surface(key, |ws| {
                assert_eq!(ws.stage_focus_in(rex_core::view::SessionView::of(&incoming)), Some("other-next"));
                assert_eq!(ws.stage_focused_block(), Some("other-pane"));
            })
            .unwrap();
            ws.on_view(incoming);

            assert_eq!(ws.snapshot().revision(), 2);
            assert_eq!(ws.main_tab_id(), Some("main"));
            assert_eq!(ws.stage_focused_block(), Some("right"));
            assert!(ws.surface.typed_by.is_some() && ws.surface.empty_preedit == EmptyPreedit::ComposingKey);
            ws.with_surface(key, |ws| {
                assert_eq!(ws.stage_focused_block(), Some("other-next"));
                assert!(ws.surface.typed_by.is_none());
                assert!(ws.surface.empty_preedit == EmptyPreedit::Idle);
            })
            .unwrap();
        })
        .unwrap();
    });
}

fn try_link(ws: &mut Workspace, pane: &str, window: &mut Window, cx: &mut Context<Workspace>) -> bool {
    let at = ws.painted_bounds(pane).unwrap().center();
    ws.activate_terminal_link(pane, PanePoint { x: 0, y: 0, at_top: true }, None, at, window, cx)
}

#[test]
fn parked_link_does_not_install_a_prompt_or_capture_keys_after_retirement() {
    with_test_workspace(
        module_path!(),
        "parked_link_does_not_install_a_prompt_or_capture_keys_after_retirement",
        |main, cx| {
            Settings::update_committed(|s| s.custom_schemes = CustomSchemes::AskFirst).unwrap();
            let stages = Stages::new(main, Scope::Tab("other".into()), cx);
            let consumed = stages
                .second
                .update(cx, |_, window, cx| {
                    stages.ws.update(cx, |ws, cx| {
                        ws.settings.link_handling = LinkHandling::Click;
                        ws.with_surface(stages.key, |ws| try_link(ws, "other-pane", window, cx)).unwrap()
                    })
                })
                .unwrap();
            let prompted = stages.ws.read(cx).pending_terminal_link.is_some();
            retire(&stages.ws, stages.key, cx);
            assert!(!stages.key("tab", cx), "the retired stage intercepted Tab");
            assert!(consumed && !prompted, "a link requiring approval must not open or install a Main prompt");
            assert!(main.update(cx, |ws, window, cx| try_link(ws, "right", window, cx)).unwrap());
            assert!(stages.ws.read(cx).pending_terminal_link.is_some());
            assert!(!stages.key("tab", cx), "the main prompt must not consume the retired window's keys");
            assert!(
                cx.update_window(main.into(), |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx)
                })
                .unwrap()
            );
            assert!(stages.ws.read(cx).pending_terminal_link.is_none());
        },
    );
}

#[test]
fn commands_in_a_presenter_and_pointer_events_after_retirement_do_not_reach_main() {
    with_test_clipboard_workspace(
        module_path!(),
        "commands_in_a_presenter_and_pointer_events_after_retirement_do_not_reach_main",
        |main, app| {
            let mut stages = app.update(|cx| Stages::new(main, Scope::Tab("main".into()), cx));
            app.update(|cx| {
                let before = stages.ws.update(cx, |ws, _| {
                    ws.surface.marked_text = Some("main preedit".into());
                    (ws.surface.placement.clone(), ws.surface.cursor_blink_at, ws.navigation, ws.consent_seq)
                });
                let (left, right, float, divider, button) = stages.ws.update(cx, |ws, _| {
                    ws.with_surface(stages.key, |ws| {
                        let bounds = |block| ws.painted_bounds(block).unwrap();
                        let float = ws.surface.placement.float_of("far").unwrap();
                        let card = float.bounds;
                        let button = ws
                            .float_button_cursors(card, float)
                            .find_map(|(b, _)| ws.button_at(b.center()).filter(|hit| hit.btn == HeaderBtn::Close))
                            .unwrap();
                        (
                            bounds("left"),
                            bounds("right"),
                            card,
                            ws.surface.placement.dividers[0].bounds.center(),
                            button,
                        )
                    })
                    .unwrap()
                });
                Settings::update_committed(|s| s.custom_schemes = CustomSchemes::AskFirst).unwrap();
                cx.write_to_clipboard(ClipboardItem::new_string("parked paste".into()));
                cx.update_window(stages.second.into(), |_, window, cx| {
                    stages.ws.update(cx, |ws, cx| {
                        // Native IME handlers run after paint, when the entered surface is Main.
                        assert!(!ws.accepts_text_input(window, cx));
                        assert_eq!(ws.marked_text_range(window, cx), None);
                        ws.unmark_text(window, cx);
                        ws.replace_and_mark_text_in_range(None, "parked preedit", None, window, cx);
                        ws.replace_text_in_range(None, "parked commit", window, cx);
                        ws.with_surface(stages.key, |ws| {
                            assert!(ws.terminal_menu("right").is_empty());
                            ws.open_find(window, cx);
                            ws.command_on("left", Command::CopyMode, window, cx);
                            ws.queue_pane_clipboard(true, cx);
                            ws.command_on("left", Command::SplitRight, window, cx);
                        })
                        .unwrap();
                    });
                })
                .unwrap();
                assert!(!stages.key("x", cx));
                retire(&stages.ws, stages.key, cx);
                // The native frame still holds the old listeners until it draws again.
                let float_header = point(float.center().x, float.top() + px(8.));
                let float_edge = point(float.right() - px(1.), float.center().y);
                let tile_header = point(right.left() + px(17.), right.top() + px(8.));
                for at in [tile_header, float_header, float_edge, divider, left.center(), button.bounds.center()] {
                    stages.gesture(MouseButton::Left, at, at + point(px(20.), px(15.)), Modifiers::default(), cx);
                }
                stages.gesture(MouseButton::Right, right.center(), right.center(), Modifiers::default(), cx);
                stages.gesture(MouseButton::Middle, right.center(), right.center(), Modifiers::default(), cx);
                cx.update_window(stages.second.into(), |_, window, cx| {
                    let scroll = ScrollEvent {
                        position: left.center(),
                        delta: ScrollDelta::Lines(point(0., 1.)),
                        ..Default::default()
                    };
                    assert!(window.dispatch_event(PlatformInput::Scroll(scroll), cx).propagate);
                })
                .unwrap();
                let ws = stages.ws.read(cx);
                assert_eq!(ws.surface.placement, before.0);
                assert_eq!(ws.surface.cursor_blink_at, before.1);
                assert_eq!(ws.navigation, before.2);
                assert_eq!(ws.consent_seq, before.3);
                assert_eq!(ws.surface.marked_text.as_deref(), Some("main preedit"));
                assert!(
                    ws.surface.drag.is_none()
                        && ws.surface.menu.is_none()
                        && ws.surface.copy.is_none()
                        && ws.surface.find.is_none()
                );
                assert!(ws.pending_terminal_link.is_none() && ws.pending_pane_focus().is_none());
                assert!(!ws.has_surface(stages.key));
            });
            stages.assert_no_request();
        },
    );
}

#[test]
fn unpresented_suspended_and_retired_panes_do_not_forward_loopback_links() {
    use crate::links::OPEN_LOG_ENV;

    with_test_clipboard_workspace_configured_at(
        module_path!(),
        "unpresented_suspended_and_retired_panes_do_not_forward_loopback_links",
        "https://fixture.invalid",
        |child, home| {
            child.env(OPEN_LOG_ENV, home.join("open.log"));
        },
        |main, app| {
            let mut stages = app.update(|cx| Stages::new(main, Scope::Tab("main".into()), cx));
            app.update(|cx| {
                let at = stages.ws.update(cx, |ws, _| {
                    for block in ["right", "other-pane"] {
                        let mut pane = ready_pane();
                        pane.feed_local(b"\x1b]8;;http://localhost:54321/check\x1b\\link\x1b]8;;\x1b\\");
                        ws.terminals.install_fixture(block, pane);
                    }
                    ws.settings.link_handling = LinkHandling::Click;
                    crate::workspace::tests::mark_test_attached(ws);
                    let ctl = ws.installed_control().unwrap().clone();
                    ws.attachments = Some(Attachments::new(ctl, ws.accepted_epoch(), ws.shown_id().into()));
                    for block in ["right", "other-pane"] {
                        assert!(ws.path_browser_connection(ws.shown_id(), block).is_some());
                    }
                    ws.with_surface(stages.key, |ws| {
                        let pane = ws.painted_bounds("right").unwrap();
                        let metrics = ws.surface.metrics.as_ref().unwrap();
                        crate::stage::text_origin(metrics, pane, crate::header::HEADER, ws.settings.terminal_anchoring)
                            + point(metrics.cell_w * 0.5, metrics.line_h * 0.5)
                    })
                    .unwrap()
                });
                draw_second(stages.second, cx);
                stages
                    .second
                    .update(cx, |_, window, cx| {
                        stages.ws.update(cx, |ws, cx| {
                            let cell = PanePoint { x: 0, y: 0, at_top: true };
                            assert!(!ws.activate_terminal_link("right", cell, None, at, window, cx));
                            ws.with_surface(stages.key, |ws| {
                                assert!(ws.pointer_pane_current("right"));
                                assert!(!ws.activate_terminal_link("other-pane", cell, None, at, window, cx));
                                assert!(ws.presenters.on_connection_lost().is_empty());
                                assert!(!ws.activate_terminal_link("right", cell, None, at, window, cx));
                                assert!(ws.surface.opened_link.is_none());
                            })
                            .unwrap();
                        });
                    })
                    .unwrap();
                retire(&stages.ws, stages.key, cx);
                // Deliver to listeners from the last frame, before the window redraws.
                stages.gesture(MouseButton::Left, at, at, Modifiers::default(), cx);
            });
            app.run_until_parked();
            stages.assert_no_request();
            assert!(!std::path::Path::new(&std::env::var_os(OPEN_LOG_ENV).unwrap()).exists());
        },
    );
}

#[test]
fn parked_float_layer_has_no_tiled_drag_handle() {
    with_test_workspace(module_path!(), "parked_float_layer_has_no_tiled_drag_handle", |main, cx| {
        let stages = Stages::new(main, layer_scope(), cx);
        stages.ws.update(cx, |ws, _| {
            assert!(ws.can_drag_tiled("right"), "the main tile should still have a handle");
            ws.with_surface(stages.key, |ws| {
                let at = ws.surface.stage_area.center();
                assert_eq!(ws.pane_under(at), Some("far"));
                assert!(ws.surface.placement.floats.is_empty());
                assert!(!ws.can_drag_tiled("far"), "a layer stage is not a tiled pane");
                assert!(!ws.arm_tiled_drag("far".into(), at));
            })
            .unwrap();
        });
        retire(&stages.ws, stages.key, cx);
    });
}
