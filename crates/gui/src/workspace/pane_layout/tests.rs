use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use futures::StreamExt;
use ghostty_vt::{Terminal, terminal::Options};
use gpui_kit::{
    AccessibleAction, App, AppContext, Bounds, Context, Entity, IntoElement, MouseButton, MouseDownEvent, MouseUpEvent,
    ParentElement, Pixels, PlatformInput, Render, Styled, Window, WindowHandle, WindowOptions, canvas, div, px, size,
};
use rex_core::pane::Pane;
use serde_json::{Value, json};

use super::Workspace;
use crate::{
    motion::Style,
    workspace::{
        SurfaceKey, pane_gestures,
        presenters::{Identity, Scope},
        tests::{
            install_test_terminal_control, install_test_terminal_peer, show_test_snapshot, test_control_peer,
            with_test_clipboard_workspace, with_test_workspace,
        },
    },
};

mod display_only;
mod input;
mod live_presenter;

fn view() -> Value {
    json!({"revision": 1, "active_window_id": "main", "windows": [
        {"window_id": "main", "focused_block_id": "left", "layers": [
            {"layer_id": "base", "kind": "tiled", "layout": {"split": {
                "direction": "horizontal", "ratio": 0.4,
                "before": {"block_id": "left"}, "after": {"block_id": "right"},
            }}, "blocks": [{"block_id": "left"}, {"block_id": "right"}]},
            {"layer_id": "stays", "kind": "floating", "bounds": [0.1, 0.15, 0.35, 0.3],
                "layout": {"block_id": "near"}, "blocks": [{"block_id": "near"}]},
            {"layer_id": "lent", "kind": "floating", "bounds": [0.6, 0.25, 0.3, 0.4],
                "layout": {"block_id": "far"}, "blocks": [{"block_id": "far"}]},
        ]},
        {"window_id": "other", "focused_block_id": "other-pane", "layers": [
            {"layer_id": "base", "kind": "tiled", "layout": {"block_id": "other-pane"},
                "blocks": [{"block_id": "other-pane"}]},
        ]},
    ]})
}

fn draw(handle: WindowHandle<Workspace>, cx: &mut App) {
    cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
}

fn ready_pane() -> Pane {
    let tty = Terminal::new(Options { cols: 20, rows: 4, max_scrollback: 0 }).unwrap();
    Pane::for_terminal(tty).unwrap()
}

fn install_image(ws: &mut Workspace) {
    let mut tty = Terminal::new(Options { cols: 20, rows: 4, max_scrollback: 0 }).unwrap();
    tty.resize(20, 4, 8, 16).unwrap();
    let mut pane = Pane::for_terminal(tty).unwrap();
    pane.feed_local(b"\x1b_Gf=32,s=1,v=1,a=T,i=1,c=1,r=1,C=1,q=2;/wAA/w==\x1b\\");
    ws.terminals.install_sized_fixture("far", pane, (20, 4));
}

fn layer_scope() -> Scope {
    Scope::Layer { tab: "main".into(), layer: "lent".into(), block: "far".into() }
}

#[test]
fn the_main_stage_removes_only_the_lent_float() {
    with_test_workspace(module_path!(), "the_main_stage_removes_only_the_lent_float", |handle, cx| {
        cx.update_window(handle.into(), |_, window, cx| {
            window.resize(size(px(960.), px(600.)));
            window.bounds_changed(cx);
        })
        .unwrap();
        handle
            .update(cx, |ws, _, _| {
                ws.motion = Style::Snappy;
                show_test_snapshot(ws, view());
                for id in ["left", "right", "near", "far"] {
                    ws.terminals.install_sized_fixture(id, ready_pane(), (20, 4));
                }
            })
            .unwrap();
        draw(handle, cx);
        let ws = handle.read(cx).unwrap();
        let before = ws.surface.placement.clone();
        let point = before.bounds_of("far").unwrap().center();
        assert_eq!(ws.pane_under(point), Some("far"));
        let mut expected_sizes = ws.terminals.pending_size_candidates();
        assert!(expected_sizes.remove("far").is_some(), "the main stage normally sizes the float");
        assert_eq!(expected_sizes.len(), 3);

        handle
            .update(cx, |ws, _, _| {
                let identity = Identity::new(ws.incarnation(), ws.endpoint(), ws.shown_id());
                assert!(ws.presenters.assign(layer_scope(), identity, ws.displayed.snapshot()).is_some());
            })
            .unwrap();
        draw(handle, cx);
        let ws = handle.read(cx).unwrap();
        assert!(ws.surface.placement.bounds_of("far").is_none(), "a lent float must not be placed");
        assert_eq!(ws.pane_under(point), Some("right"));
        assert!(ws.surface.ghosts.is_empty());
        assert!(!ws.surface.painted_grids.contains_key("far"));
        assert_eq!(ws.terminals.pending_size_candidates(), expected_sizes);
        let mut expected = before;
        expected.panes.retain(|(block, _)| block != "far");
        expected.floats.retain(|float| float.layer != "lent");
        assert_eq!(ws.surface.placement, expected);
    });
}

#[test]
fn review_focus_minimize_finds_the_main_float_under_peer_focus() {
    with_test_workspace(module_path!(), "review_focus_minimize_finds_the_main_float_under_peer_focus", |handle, cx| {
        let (rt, _, mut peer) = handle
            .update(cx, |ws, window, cx| {
                let fixture = crate::workspace::tests::bootstrap_test_terminal_peer(ws);
                let mut view = view();
                view["windows"][0]["focused_block_id"] = json!("near");
                show_test_snapshot(ws, view.clone());
                ws.open_test_presenter("other", cx);
                window.activate_window();
                view["revision"] = json!(2);
                view["active_window_id"] = json!("other");
                show_test_snapshot(ws, view);
                let (tx, mut rx) = crate::workspace::ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let _earlier = ws.focus_order.track(ws.accepted_epoch());
                ws.command(crate::workspace::Command::MinimizePane, cx);
                assert!(matches!(rx.try_recv(), Ok(crate::workspace::Ordered::Focus { method: "session.set_layer_state", payload, .. })
                    if payload["layer_id"] == "stays" && payload["state"] == "minimized"),
                    "minimizing the visible float must enqueue a mutation for its layer");
                fixture
            })
            .unwrap();
        // No mutation was run: the queue is observed above instead of starting its worker.
        rt.block_on(async {
            use futures::StreamExt;
            assert!(tokio::time::timeout(std::time::Duration::from_millis(100), peer.next()).await.is_err());
        });
    });
}

#[test]
fn explicit_stage_scope() {
    with_test_workspace(module_path!(), "explicit_stage_scope", |handle, cx| {
        handle
            .update(cx, |ws, _, _| {
                ws.motion = Style::Off;
                show_test_snapshot(ws, view());
            })
            .unwrap();

        for (scope, tab, pane) in [
            (Scope::Tab("other".into()), Some("other"), Some("other-pane")),
            (layer_scope(), Some("main"), Some("far")),
            (Scope::Tab("missing".into()), None, None),
        ] {
            handle.update(cx, |ws, _, _| ws.surface.scope = Some(scope)).unwrap();
            draw(handle, cx);
            let ws = handle.read(cx).unwrap();
            assert_eq!(ws.snapshot().active_window_id(), Some("main"));
            assert_eq!(ws.surface.stage_window.as_deref(), tab);
            assert_eq!(ws.stage_focused_block(), pane);
            assert_eq!(ws.pane_under(ws.surface.stage_area.center()), pane);
            assert!(ws.surface.placement.floats.is_empty(), "the layer must not become a floating card");
            assert!(ws.surface.placement.dividers.is_empty());
            assert!(ws.surface.float_shelf.slots().is_empty());
            let expected: Vec<_> = pane.into_iter().map(|block| (block.to_owned(), ws.surface.stage_area)).collect();
            assert_eq!(ws.surface.placement.panes, expected);
        }
    });
}

#[test]
fn shelf_press_on_a_background_stage_uses_its_tab() {
    use crate::float_shelf::{Press, Tab, Target, shelf_layout};

    with_test_workspace(module_path!(), "shelf_press_on_a_background_stage_uses_its_tab", |main, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        main.update(cx, |ws, window, _| {
            install_test_terminal_control(ws, ctl, rt.handle().clone(), |_| {});
            let mut snapshot = view();
            snapshot["revision"] = json!(100);
            snapshot["windows"][1]["layers"].as_array_mut().unwrap().push(json!({
                "layer_id": "card", "kind": "floating", "state": "minimized",
                "layout": {"block_id": "parked-pane"}, "blocks": [{"block_id": "parked-pane"}],
            }));
            show_test_snapshot(ws, snapshot);
            let accepted = Tab::new(ws.accepted_epoch(), ws.endpoint(), ws.shown_id(), "main");
            ws.surface.float_shelf.accept_tab(Some(accepted.clone()));
            ws.surface.scope = Some(Scope::Tab("other".into()));

            let stage_tab = ws.stage_shelf_tab("other").unwrap();
            let corner = ws.settings.minimized_float_corner;
            let slots = shelf_layout(window.bounds(), corner, 32., [Target::Layer("card".into())].into_iter());
            let slot = &slots[0];
            assert!(ws.valid_shelf_press(&Press::new(stage_tab, slot, slot.bounds.center(), corner)));
            assert!(!ws.valid_shelf_press(&Press::new(accepted, slot, slot.bounds.center(), corner)));
        })
        .unwrap();
    });
}

type StageProbe = Rc<dyn Fn(&Workspace, &mut Window)>;

pub(in crate::workspace) struct SecondStage {
    workspace: Entity<Workspace>,
    key: Rc<Cell<Option<SurfaceKey>>>,
    show_stage: bool,
    probe: Option<StageProbe>,
}

impl Render for SecondStage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.key.get() {
            Some(key) if self.show_stage => {
                let stage = crate::stage::stage_for_surface(self.workspace.clone(), key, false);
                let Some(probe) = self.probe.clone() else { return stage.into_any_element() };
                let workspace = self.workspace.clone();
                div()
                    .size_full()
                    .child(stage)
                    .child(
                        canvas(
                            move |_, window, cx| {
                                workspace.update(cx, |ws, _| ws.with_surface(key, |ws| probe(ws, window)).unwrap());
                            },
                            |_, _, _, _| {},
                        )
                        .absolute(),
                    )
                    .into_any_element()
            }
            Some(key) => {
                self.workspace.update(cx, |_, cx| pane_gestures::cancelled_release_input(key, cx).into_any_element())
            }
            None => div().into_any_element(),
        }
    }
}

pub(in crate::workspace) fn second_stage(workspace: &Entity<Workspace>, cx: &mut App) -> WindowHandle<SecondStage> {
    cx.open_window(WindowOptions::default(), |window, cx| {
        window.resize(size(px(740.), px(480.)));
        window.bounds_changed(cx);
        window.set_scale_factor(1.5);
        cx.new(|_| SecondStage { workspace: workspace.clone(), key: Rc::default(), show_stage: true, probe: None })
    })
    .unwrap()
}

pub(in crate::workspace) fn park(handle: WindowHandle<SecondStage>, scope: Scope, cx: &mut App) -> SurfaceKey {
    handle
        .update(cx, |stage, window, cx| {
            let key = stage.workspace.update(cx, |ws, cx| {
                let identity = Identity::new(ws.incarnation(), ws.endpoint(), ws.shown_id());
                let token = ws.presenters.assign(scope, identity, ws.displayed.snapshot()).unwrap();
                ws.park_surface(token, cx.focus_handle(), window).unwrap()
            });
            stage.key.set(Some(key));
            key
        })
        .unwrap()
}

pub(in crate::workspace) fn retire(workspace: &Entity<Workspace>, key: SurfaceKey, cx: &mut App) {
    workspace.update(cx, |ws, cx| {
        ws.remove_surface(key, cx);
        let SurfaceKey::Presenter(token) = key else { unreachable!() };
        ws.presenters.on_window_closed_or_restored(token);
    });
}

pub(in crate::workspace) fn draw_second(handle: WindowHandle<SecondStage>, cx: &mut App) {
    cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
}

fn assert_float_fractions(card: Bounds<Pixels>, area: Bounds<Pixels>, fractions: [f32; 4]) {
    let origin = card.origin - area.origin;
    for (actual, expected) in [
        origin.x / area.size.width,
        origin.y / area.size.height,
        card.size.width / area.size.width,
        card.size.height / area.size.height,
    ]
    .into_iter()
    .zip(fractions)
    {
        assert!((actual - expected).abs() < 0.0001, "{actual} != {expected}");
    }
}

#[test]
fn interleaved_stages_keep_their_geometry_hits_and_textures() {
    with_test_clipboard_workspace(
        module_path!(),
        "interleaved_stages_keep_their_geometry_hits_and_textures",
        |main, app| {
            let (second, layer_image) = app.update(|cx| {
                cx.update_window(main.into(), |_, window, cx| {
                    window.resize(size(px(960.), px(600.)));
                    window.bounds_changed(cx);
                    window.set_scale_factor(1.0);
                })
                .unwrap();
                let workspace = main
                    .update(cx, |ws, _, cx| {
                        ws.motion = Style::Off;
                        let mut snapshot = view();
                        snapshot["windows"][1]["layers"].as_array_mut().unwrap().push(json!({
                            "layer_id": "other-card", "kind": "floating", "bounds": [0.1, 0.15, 0.35, 0.3],
                            "layout": {"block_id": "other-float"}, "blocks": [{"block_id": "other-float"}],
                        }));
                        show_test_snapshot(ws, snapshot);
                        for id in ["left", "right", "near", "other-pane", "other-float"] {
                            ws.terminals.install_fixture(id, ready_pane());
                        }
                        install_image(ws);
                        cx.entity()
                    })
                    .unwrap();
                let second = second_stage(&workspace, cx);
                let tab = park(second, Scope::Tab("other".into()), cx);

                draw(main, cx);
                let (original, hit, main_image) = {
                    let ws = workspace.read(cx);
                    let area = ws.surface.stage_area;
                    let float = ws.surface.placement.float_of("far").unwrap();
                    assert_float_fractions(float.bounds, area, [0.6, 0.25, 0.3, 0.4]);
                    let hit = float.bounds.center();
                    assert_eq!(ws.pane_under(hit), Some("far"));
                    assert_eq!(ws.surface.placement.dividers.len(), 1);
                    assert!(!ws.surface.painted_grids.contains_key("other-pane"));
                    let image = ws.surface.images["far"].get(1).unwrap().clone();
                    assert_eq!(ws.surface.scroll_geometry.unwrap().2, 1.0);
                    (ws.surface.placement.clone(), hit, image)
                };
                draw_second(second, cx);
                workspace.update(cx, |ws, _| {
                    ws.with_surface(tab, |ws| {
                        assert_eq!(ws.surface.stage_window.as_deref(), Some("other"));
                        assert_eq!(ws.header_allow("other-pane").panes, 2, "headers count the stage's tab");
                        assert_eq!(ws.pane_under(hit), Some("other-pane"));
                        let area = ws.surface.stage_area;
                        let card = ws.surface.placement.float_of("other-float").unwrap();
                        assert_float_fractions(card.bounds, area, [0.1, 0.15, 0.35, 0.3]);
                        assert_eq!(ws.pane_under(card.bounds.center()), Some("other-float"));
                        assert_eq!(ws.surface.painted_grids.len(), 2);
                        assert!(ws.surface.painted_grids.contains_key("other-pane"));
                        assert!(ws.surface.painted_grids.contains_key("other-float"));
                        assert!(ws.surface.images.is_empty());
                    })
                    .unwrap();
                    assert_eq!(ws.surface.stage_window.as_deref(), Some("main"));
                    assert_eq!(ws.pane_under(hit), Some("far"));
                    assert_eq!(ws.surface.images["far"].get(1).unwrap().id, main_image.id);

                    let mut missing = view();
                    missing["revision"] = json!(2);
                    missing["windows"].as_array_mut().unwrap().pop();
                    show_test_snapshot(ws, missing);
                });
                draw_second(second, cx);
                workspace.update(cx, |ws, _| {
                    ws.with_surface(tab, |ws| {
                        assert!(ws.surface.placement.panes.is_empty());
                        assert!(ws.surface.painted_grids.is_empty());
                        assert_eq!(ws.pane_under(hit), None);
                    })
                    .unwrap();
                });
                retire(&workspace, tab, cx);

                let layer = park(second, layer_scope(), cx);
                draw_second(second, cx);
                let layer_image = workspace.update(cx, |ws, _| {
                    let area = ws.surface.stage_area;
                    let image = ws
                        .with_surface(layer, |ws| {
                            assert_ne!(ws.surface.stage_area.size, area.size);
                            assert_eq!(ws.surface.placement.panes, [("far".into(), ws.surface.stage_area)]);
                            assert!(ws.surface.placement.floats.is_empty());
                            assert_eq!(ws.pane_under(hit), Some("far"));
                            assert!(ws.surface.painted_grids.contains_key("far"));
                            assert_eq!(ws.surface.scroll_geometry.unwrap().2, 1.5);
                            ws.surface.images["far"].get(1).unwrap().clone()
                        })
                        .unwrap();
                    assert_eq!(ws.surface.placement, original);
                    assert_eq!(ws.surface.images["far"].get(1).unwrap().id, main_image.id);
                    image
                });
                assert_ne!(layer_image.id, main_image.id);
                for (window, own, foreign) in
                    [(main.into(), &main_image, &layer_image), (second.into(), &layer_image, &main_image)]
                {
                    cx.update_window(window, |_, window, _| {
                        assert!(window.has_image_atlas_entry(own));
                        assert!(!window.has_image_atlas_entry(foreign));
                    })
                    .unwrap();
                }
                draw(main, cx);
                let ws = workspace.read(cx);
                assert_eq!(ws.pane_under(hit), Some("right"));
                assert!(!ws.surface.painted_grids.contains_key("far"));
                assert!(!ws.surface.images.contains_key("far"));
                assert!(ws.terminals.pending_grid("far").is_none());
                assert_eq!(ws.surface.placement.dividers, original.dividers);
                for block in ["left", "right", "near"] {
                    assert_eq!(ws.surface.placement.bounds_of(block), original.bounds_of(block));
                }
                retire(&workspace, layer, cx);
                (second, layer_image)
            });
            app.update(|cx| {
                second.update(cx, |_, window, _| assert!(!window.has_image_atlas_entry(&layer_image))).unwrap();
                // A stage element can outlive its assignment until its next draw.
                draw_second(second, cx);
            });
        },
    );
}

#[test]
fn dock_button_on_a_background_stage_with_no_tiled_pane_is_disabled() {
    use crate::header::HeaderBtn;

    with_test_workspace(
        module_path!(),
        "dock_button_on_a_background_stage_with_no_tiled_pane_is_disabled",
        |main, cx| {
            let workspace = main
                .update(cx, |ws, _, cx| {
                    let mut snapshot = view();
                    snapshot["windows"][1]["layers"] = json!([{
                        "layer_id": "card", "kind": "floating", "bounds": [0.05, 0.1, 0.8, 0.5],
                        "layout": {"block_id": "other-pane"}, "blocks": [{"block_id": "other-pane"}],
                    }]);
                    ws.motion = Style::Off;
                    show_test_snapshot(ws, snapshot);
                    cx.entity()
                })
                .unwrap();
            let second = second_stage(&workspace, cx);
            let key = park(second, Scope::Tab("other".into()), cx);
            draw(main, cx);
            draw_second(second, cx);

            let dock = |ws: &Workspace, block| {
                let card = ws.surface.placement.float_of(block).unwrap();
                let bounds = ws.painted_bounds(block).unwrap_or(card.bounds);
                ws.float_button_cursors(card.bounds, card)
                    .find_map(|(button, cursor)| {
                        ws.button_at(button.center()).filter(|hit| hit.btn == HeaderBtn::Dock).map(|hit| (hit, cursor))
                    })
                    .unwrap_or_else(|| panic!("missing Dock Pane button for {block} at {bounds:?}"))
            };
            assert!(dock(workspace.read(cx), "far").0.enabled);
            let observed = Rc::new(Cell::new(false));
            second
                .update(cx, |stage, _, _| {
                    let observed = observed.clone();
                    stage.probe = Some(Rc::new(move |ws, window| {
                        let (hit, cursor) = dock(ws, "other-pane");
                        assert!(!hit.enabled, "a tile in the active tab is not a docking target here");
                        assert_eq!(cursor, gpui_kit::CursorStyle::Arrow);
                        let nodes = ws.pane_header_nodes(
                            &ws.surface.painted,
                            gpui_kit::point(px(0.), px(0.)),
                            Some(hit.bounds.center()),
                            window,
                        );
                        let dock = nodes.iter().find(|n| n.node.label() == Some("Dock Pane")).unwrap();
                        assert!(dock.node.is_disabled());
                        assert!(!dock.node.supports_action(AccessibleAction::Click));
                        assert!(dock.action.is_none());
                        observed.set(true);
                    }));
                })
                .unwrap();
            draw_second(second, cx);
            assert!(observed.get());
            retire(&workspace, key, cx);
        },
    );
}

#[test]
fn a_parked_stage_does_not_offer_the_main_windows_resume_card() {
    with_test_workspace(module_path!(), "a_parked_stage_does_not_offer_the_main_windows_resume_card", |main, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        let workspace = main
            .update(cx, |ws, _, cx| {
                install_test_terminal_control(ws, ctl, rt.handle().clone(), |_| {});
                ws.surface.window_active = true;
                cx.entity()
            })
            .unwrap();
        let second = second_stage(&workspace, cx);
        let key = park(second, Scope::Tab("w1".into()), cx);
        workspace.update(cx, |ws, _| {
            assert!(ws.resume_menu_ready("b1"));
            ws.with_surface(key, |ws| {
                ws.surface.window_active = true;
                assert!(!ws.resume_menu_ready("b1"), "the resume card is part of the main window's chrome");
            })
            .unwrap();
        });
        retire(&workspace, key, cx);
    });
}

#[test]
fn cancelled_float_release_fallback_is_main_only() {
    with_test_workspace(module_path!(), "cancelled_float_release_fallback_is_main_only", |main, cx| {
        let workspace = main
            .update(cx, |ws, _, cx| {
                show_test_snapshot(ws, view());
                ws.suppress_left_drag_release(false);
                cx.entity()
            })
            .unwrap();
        let second = second_stage(&workspace, cx);
        let key = park(second, Scope::Tab("other".into()), cx);
        // A window without a live stage must not consume input through the fallback.
        second.update(cx, |stage, _, _| stage.show_stage = false).unwrap();
        draw_second(second, cx);

        let release = || PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, ..Default::default() });
        let press = || PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, ..Default::default() });
        for event in [release(), press()] {
            workspace.update(cx, |ws, _| {
                ws.with_surface(key, |ws| ws.suppress_left_drag_release(false)).unwrap();
            });
            let result = cx.update_window(second.into(), |_, window, cx| window.dispatch_event(event, cx)).unwrap();
            assert!(result.propagate);
            workspace.update(cx, |ws, _| {
                assert!(ws.pane_drag_captures_pointer(), "input in the second window cleared the main suppression");
                ws.with_surface(key, |ws| assert!(ws.surface.left_drag_release.is_some())).unwrap();
            });
        }

        // The painted listener can outlive the assignment until the next frame.
        retire(&workspace, key, cx);
        second.update(cx, |_, window, cx| window.dispatch_event(release(), cx)).unwrap();
        assert!(workspace.read(cx).pane_drag_captures_pointer());
    });
}

#[test]
fn a_parked_redraw_timer_cannot_wake_a_removed_or_replacement_surface() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_parked_redraw_timer_cannot_wake_a_removed_or_replacement_surface",
        |main, app| {
            let frames = Rc::new(Cell::new(0));
            let (workspace, key, other) = app.update(|cx| {
                let workspace = main
                    .update(cx, |ws, _, cx| {
                        show_test_snapshot(ws, view());
                        cx.entity()
                    })
                    .unwrap();
                let second = second_stage(&workspace, cx);
                let key = park(second, Scope::Tab("other".into()), cx);
                let due = std::time::Instant::now() + Duration::from_secs(1);
                workspace.update(cx, |ws, cx| {
                    ws.surface.images_due = Some(due);
                    ws.with_surface(key, |ws| ws.redraw_images_at(due, cx)).unwrap();
                });
                second
                    .update(cx, |window, _, _| {
                        let frames = frames.clone();
                        window.probe = Some(Rc::new(move |_, _| frames.set(frames.get() + 1)));
                    })
                    .unwrap();
                draw_second(second, cx);
                (workspace, key, second)
            });
            app.run_until_parked();
            let first = frames.get();
            app.advance_clock(Duration::from_secs(2));
            app.run_until_parked();
            assert_eq!(frames.get(), first + 1);
            let replacement = app.update(|cx| {
                let due = std::time::Instant::now() + Duration::from_secs(1);
                workspace.update(cx, |ws, cx| {
                    assert!(ws.surface.images_due.is_some());
                    ws.with_surface(key, |ws| {
                        assert!(ws.surface.images_due.is_none());
                        ws.redraw_images_at(due, cx);
                    })
                    .unwrap();
                });
                retire(&workspace, key, cx);
                let replacement = park(other, Scope::Tab("other".into()), cx);
                assert_ne!(replacement, key);
                workspace.update(cx, |ws, _| {
                    assert!(ws.with_surface(key, |_| panic!("removed surface entered")).is_none());
                    ws.with_surface(replacement, |ws| ws.surface.images_due = Some(due)).unwrap();
                });
                draw_second(other, cx);
                replacement
            });
            app.run_until_parked();
            let after_retiring = frames.get();
            app.advance_clock(Duration::from_secs(2));
            app.run_until_parked();
            assert_eq!(frames.get(), after_retiring);
            app.update(|cx| {
                workspace.update(cx, |ws, _| {
                    assert!(ws.surface.images_due.is_some());
                    ws.with_surface(replacement, |ws| assert!(ws.surface.images_due.is_some())).unwrap();
                })
            });
        },
    );
}
