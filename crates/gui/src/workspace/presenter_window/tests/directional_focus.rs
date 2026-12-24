use super::*;
use crate::workspace::tests::pin_test_quick_tab;
use rex_core::focus_direction::Direction;

fn zoom_view(field: &str) -> Value {
    let mut view = commands_view(false);
    let tab = &mut view["windows"][1];
    tab[field] = json!(TARGET);
    tab["layers"].as_array_mut().unwrap().push(json!({
        "layer_id": "card", "kind": "floating", "bounds": [0.6, 0.1, 0.2, 0.3],
        "layout": {"block_id": "card-pane"}, "blocks": [{"block_id": "card-pane", "flavor": rex_core::session::SHELL_FLAVOR}],
    }));
    view["active_window_id"] = json!("presented");
    view
}

fn check_focus_request(
    owner: WindowHandle<Workspace>,
    cx: &mut App,
    rt: &tokio::runtime::Runtime,
    peer: &mut super::super::super::super::tests::TestPeer,
    mut messages: tokio::sync::mpsc::UnboundedReceiver<Msg>,
    expected: &str,
) {
    admit_surface_submission(owner, cx, rt, &mut messages);
    rt.block_on(async {
        let rpc = next_routing_request(peer).await;
        assert_eq!(rpc["method"], "session.focus_block");
        assert_eq!(rpc["payload"], json!({"session_id":"fixture", "block_id": expected}));
        answer_request(peer, &rpc, json!({"revision": 9})).await;
    });
}

fn with_focus_test(name: &str, run: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static) {
    with_test_workspace_using(module_path!(), name, true, run);
}

fn focus_out_of_zoom(name: &str, surface: &'static str, field: &'static str) {
    with_focus_test(name, move |owner, cx| {
        let (rt, mut peer, messages, detached) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, zoom_view(field));
                let messages = start_ordered_worker(ws, &rt);
                let detached = match surface {
                    "main" => {
                        assert_eq!(
                            ws.directional_pane(ws.stage_tab().unwrap(), TARGET, Direction::Right, true, &[]),
                            Some(ALT)
                        );
                        present(ws, "peer", cx);
                        None
                    }
                    "tab" => {
                        ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"], "action":"pane.focus.right"}]}));
                        Some(present(ws, "presented", cx))
                    }
                    "quick" => {
                        pin_test_quick_tab(ws);
                        assert!(!ws.allows_quick_rpc("session.focus_block", &json!({"block_id":ALT})));
                        None
                    }
                    _ => unreachable!(),
                };
                let presenter =
                    detached.map_or(Presenter::Main, |handle| Presenter::Window(handle.read(cx).unwrap().token));
                assert!(ws.presented_block_target(presenter, ALT).is_none(), "a zoom-hidden pane cannot take input");
                if detached.is_none() {
                    ws.command(Command::Focus("right"), cx);
                }
                (rt, peer, messages, detached)
            })
            .unwrap();
        if let Some(detached) = detached {
            press(detached, cx, &binding_press());
        }
        check_focus_request(owner, cx, &rt, &mut peer, messages, ALT);
    });
}

#[::core::prelude::v1::test]
fn main_window_directional_focus_reaches_a_zoom_hidden_tile() {
    focus_out_of_zoom("main_window_directional_focus_reaches_a_zoom_hidden_tile", "main", "tiled_zoomed_block_id");
}

#[::core::prelude::v1::test]
fn tab_window_directional_focus_reaches_a_zoom_hidden_tile() {
    focus_out_of_zoom("tab_window_directional_focus_reaches_a_zoom_hidden_tile", "tab", "tiled_zoomed_block_id");
}

#[::core::prelude::v1::test]
fn quick_terminal_directional_focus_reaches_a_zoom_hidden_tile() {
    focus_out_of_zoom("quick_terminal_directional_focus_reaches_a_zoom_hidden_tile", "quick", "tiled_zoomed_block_id");
}

/// Rex steps through TARGET, ALT and the floating card in that order, whichever of them is zoomed.
fn step_through_zoom(
    name: &'static str,
    open: fn(&mut Workspace, &mut Context<Workspace>),
    cases: &[(&'static str, &'static str, bool, &'static str)],
) {
    for &(field, zoomed, forward, expected) in cases {
        with_focus_test(name, move |owner, cx| {
            let (rt, mut peer, messages) = owner
                .update(cx, |ws, _, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    let mut view = zoom_view(field);
                    view["windows"][1][field] = json!(zoomed);
                    view["windows"][1]["focused_block_id"] = json!(zoomed);
                    show_test_snapshot(ws, view);
                    let messages = start_ordered_worker(ws, &rt);
                    open(ws, cx);
                    assert_eq!(ws.stage_focused_block(), Some(zoomed));
                    ws.command(Command::CyclePane(forward), cx);
                    (rt, peer, messages)
                })
                .unwrap();
            check_focus_request(owner, cx, &rt, &mut peer, messages, expected);
        });
    }
}

const STEPS: &[(&str, &str, bool, &str)] = &[
    ("tiled_zoomed_block_id", TARGET, true, ALT),
    ("tiled_zoomed_block_id", TARGET, false, "card-pane"),
    ("tiled_zoomed_block_id", ALT, false, TARGET),
    ("zoomed_block_id", "card-pane", true, TARGET),
    ("zoomed_block_id", "card-pane", false, ALT),
];

#[::core::prelude::v1::test]
fn next_and_previous_pane_ignore_zoom_beside_a_tab_window() {
    step_through_zoom(
        "next_and_previous_pane_ignore_zoom_beside_a_tab_window",
        |ws, cx| {
            present(ws, "peer", cx);
        },
        STEPS,
    );
}

#[::core::prelude::v1::test]
fn next_and_previous_pane_ignore_zoom_in_the_quick_terminal() {
    step_through_zoom(
        "next_and_previous_pane_ignore_zoom_in_the_quick_terminal",
        |ws, _| pin_test_quick_tab(ws),
        STEPS,
    );
}

#[::core::prelude::v1::test]
fn next_and_previous_pane_skip_a_pane_in_its_own_window() {
    step_through_zoom(
        "next_and_previous_pane_skip_a_pane_in_its_own_window",
        |ws, cx| {
            ws.open_test_presenter_scope(Scope::Layer { tab: "presented".into(), layer: "card".into() }, cx);
            assert!(ws.lent_pane_presenter("card-pane").is_some());
        },
        &[("tiled_zoomed_block_id", TARGET, true, ALT), ("tiled_zoomed_block_id", TARGET, false, ALT)],
    );
}

#[::core::prelude::v1::test]
fn tab_window_directional_focus_reaches_a_tile_from_a_fullscreen_float() {
    with_focus_test("tab_window_directional_focus_reaches_a_tile_from_a_fullscreen_float", |owner, cx| {
        let (rt, mut peer, messages, detached) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let mut view = zoom_view("zoomed_block_id");
                view["windows"][1]["zoomed_block_id"] = json!("card-pane");
                view["windows"][1]["focused_block_id"] = json!("card-pane");
                show_test_snapshot(ws, view);
                ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"], "action":"pane.focus.left"}]}));
                let detached = present(ws, "presented", cx);
                let surface = Presenter::Window(detached.read(cx).unwrap().token);
                assert!(ws.presented_block_target(surface, TARGET).is_none());
                let messages = start_ordered_worker(ws, &rt);
                (rt, peer, messages, detached)
            })
            .unwrap();
        press(detached, cx, &binding_press());
        check_focus_request(owner, cx, &rt, &mut peer, messages, TARGET);
    });
}

fn cancelled_direction(name: &str, reselect_before_notice: bool, expire_before_submission: bool) {
    with_focus_test(name, move |owner, cx| {
        let (rt, mut peer, mut messages, detached, mut view) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let mut view = commands_view(true);
                view["active_window_id"] = json!("presented");
                view["windows"][1]["focused_block_id"] = json!(ALT);
                show_test_snapshot(ws, view.clone());
                ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"], "action":"pane.focus.right"}]}));
                let detached = present(ws, "presented", cx);
                let messages = start_ordered_worker(ws, &rt);
                (rt, peer, messages, detached, view)
            })
            .unwrap();
        let token = detached.read(cx).unwrap().token;
        let stage = SurfaceKey::Presenter(token);
        press(detached, cx, &binding_press());
        owner
            .update(cx, |ws, _, cx| {
                let choice = ws.surface_for(stage).unwrap().presenter_pane_focus.as_ref().unwrap();
                assert_eq!(choice.block(), TARGET);
                view["revision"] = json!(2);
                view["windows"][1]["layers"][1]["state"] = json!("minimized");
                show_test_snapshot(ws, view.clone());
                ws.presenters_view_installed();
                if expire_before_submission {
                    ws.age_directional_hold(stage, crate::workspace::directional_hold::DEADLINE);
                    ws.drain_directional_holds(cx);
                    assert_eq!(ws.directional_hold_len(stage), None);
                }
            })
            .unwrap();
        admit_surface_submission(owner, cx, &rt, &mut messages);
        let cancelled = rt.block_on(async {
            let notice =
                tokio::time::timeout(std::time::Duration::from_secs(3), messages.recv()).await.unwrap().unwrap();
            assert!(matches!(&notice, Msg::PresenterFocusCancelled(cancelled) if cancelled.token == token));
            no_input(&mut peer).await;
            notice
        });
        let reselect = |ws: &mut Workspace| ws.with_surface(stage, |ws| ws.focus_presented_pane(ALT)).unwrap();
        owner
            .update(cx, |ws, _, cx| {
                if reselect_before_notice {
                    reselect(ws);
                }
                ws.on_msg(cancelled, cx);
                view["revision"] = json!(3);
                show_test_snapshot(ws, view.clone());
                ws.presenters_view_installed();
                let choice = ws.surface_for(stage).unwrap().presenter_pane_focus.as_ref().unwrap();
                assert_eq!(choice.needs_reselection, !reselect_before_notice);
                if !reselect_before_notice {
                    assert_eq!(ws.presenter_input_block(token), None);
                    reselect(ws);
                }
                let choice = ws.surface_for(stage).unwrap().presenter_pane_focus.as_ref().unwrap();
                assert!(!choice.needs_reselection);
                assert_eq!(choice.block(), ALT);
            })
            .unwrap();
        rt.block_on(async {
            let rpc = next_routing_request(&mut peer).await;
            assert_eq!(rpc["method"], "session.focus_block");
            assert_eq!(rpc["payload"]["block_id"], ALT);
            answer_request(&mut peer, &rpc, json!({"revision": 4})).await;
            no_input(&mut peer).await;
        });
        owner
            .update(cx, |ws, _, _| {
                view["revision"] = json!(4);
                view["windows"][1]["layers"][1]["state"] = json!("normal");
                show_test_snapshot(ws, view);
                ws.presenters_view_installed();
                assert_eq!(ws.presenter_input_block(token), Some(ALT));
            })
            .unwrap();
        press(detached, cx, &binding_press());
        check_focus_request(owner, cx, &rt, &mut peer, messages, TARGET);
    });
}

#[::core::prelude::v1::test]
fn a_detached_tab_prompts_for_reselection_when_directional_focus_is_cancelled() {
    cancelled_direction("a_detached_tab_prompts_for_reselection_when_directional_focus_is_cancelled", false, false);
}

#[::core::prelude::v1::test]
fn a_detached_tab_requires_reselection_when_submission_is_cancelled_after_expiry() {
    cancelled_direction("a_detached_tab_requires_reselection_when_submission_is_cancelled_after_expiry", false, true);
}

#[::core::prelude::v1::test]
fn a_cancelled_directional_move_does_not_invalidate_a_newer_pane_choice() {
    cancelled_direction("a_cancelled_directional_move_does_not_invalidate_a_newer_pane_choice", true, false);
}

#[::core::prelude::v1::test]
fn directional_focus_crosses_layers_and_skips_lent_and_minimized_panes() {
    with_focus_test("directional_focus_crosses_layers_and_skips_lent_and_minimized_panes", |owner, cx| {
        let (_rt, _listener, _peer) = owner
            .update(cx, |ws, _, cx| {
                let fixture = bootstrap_test_terminal_peer(ws);
                let mut view = zoom_view("tiled_zoomed_block_id");
                view["windows"][1]["tiled_zoomed_block_id"] = Value::Null;
                view["windows"][1]["layers"][1]["bounds"][0] = json!(0.5);
                show_test_snapshot(ws, view.clone());
                let right = |ws: &Workspace| {
                    ws.directional_pane(ws.stage_tab().unwrap(), TARGET, Direction::Right, true, &["card-pane"])
                        .unwrap()
                        .to_owned()
                };
                assert_eq!(right(ws), "card-pane");
                assert_eq!(
                    ws.directional_pane(ws.stage_tab().unwrap(), "card-pane", Direction::Left, true, &[]),
                    Some(TARGET)
                );
                let scope = Scope::Layer { tab: "presented".into(), layer: "card".into() };
                ws.open_test_presenter_scope(scope, cx);
                assert!(ws.lent_pane_presenter("card-pane").is_some());
                assert_eq!(right(ws), ALT);
                view["revision"] = json!(2);
                view["windows"][1]["layers"][1]["state"] = json!("minimized");
                show_test_snapshot(ws, view);
                ws.presenters_view_installed();
                assert!(ws.lent_pane_presenter("card-pane").is_none());
                assert_eq!(right(ws), ALT);
                fixture
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn detached_tab_directional_ties_follow_its_own_confirmed_visits() {
    with_focus_test("detached_tab_directional_ties_follow_its_own_confirmed_visits", |owner, cx| {
        let (rt, mut peer, messages, detached) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let mut view = commands_view(false);
                view["active_window_id"] = json!("main");
                let tab = &mut view["windows"][1];
                tab["focused_block_id"] = json!(ALT);
                let layer = &mut tab["layers"][0];
                layer["layout"]["split"]["after"] = json!({"split": {"direction":"vertical", "ratio":0.5,
                "before":{"block_id":ALT}, "after":{"block_id":"lower"}}});
                layer["blocks"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"block_id":"lower", "flavor": rex_core::session::SHELL_FLAVOR}));
                show_test_snapshot(ws, view.clone());
                ws.note_recent_view();
                let detached = present(ws, "presented", cx);
                for (revision, block) in [(2, "lower"), (3, TARGET)] {
                    view["revision"] = json!(revision);
                    view["windows"][1]["focused_block_id"] = json!(block);
                    show_test_snapshot(ws, view.clone());
                    ws.presenters_view_installed();
                    ws.note_recent_view();
                }
                assert_eq!(ws.main_tab_id(), Some("main"));
                assert!(ws.history.recent_panes("fixture", "presented").is_empty());
                ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"], "action":"pane.focus.right"}]}));
                let messages = start_ordered_worker(ws, &rt);
                (rt, peer, messages, detached)
            })
            .unwrap();
        press(detached, cx, &binding_press());
        check_focus_request(owner, cx, &rt, &mut peer, messages, "lower");
    });
}
