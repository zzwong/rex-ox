use super::*;
use crate::workspace::tests::pin_test_quick_tab;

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
                        assert_eq!(ws.directional_pane(ws.stage_tab().unwrap(), TARGET, "right", true, &[]), Some(ALT));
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

#[::core::prelude::v1::test]
fn tab_window_directional_focus_reaches_a_fullscreen_hidden_tile() {
    focus_out_of_zoom("tab_window_directional_focus_reaches_a_fullscreen_hidden_tile", "tab", "zoomed_block_id");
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
                    ws.directional_pane(ws.stage_tab().unwrap(), TARGET, "right", true, &["card-pane"])
                        .unwrap()
                        .to_owned()
                };
                assert_eq!(right(ws), "card-pane");
                assert_eq!(ws.directional_pane(ws.stage_tab().unwrap(), "card-pane", "left", true, &[]), Some(TARGET));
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
