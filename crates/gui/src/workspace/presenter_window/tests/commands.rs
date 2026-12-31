use super::*;
use crate::theme::{Theme, color};
use crate::workspace::tests::with_test_workspace_using;

#[path = "directional_focus.rs"]
mod directional_focus;
#[path = "directional_hold.rs"]
mod directional_hold;
#[path = "lent_close.rs"]
mod lent_close;
#[path = "shortcut_context.rs"]
mod shortcut_context;
#[path = "terminal_only.rs"]
mod terminal_only;

// TestApp provides native-window activation and a clipboard without contacting a desktop.
fn with_presenter_test(name: &str, run: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static) {
    with_test_workspace_using(module_path!(), name, true, run);
}

const TARGET: &str = "presented-pane";
const ALT: &str = "presented-sibling";
const TABS: &[&str] = &["main", "presented", "peer"];

fn commands_view(floating: bool) -> Value {
    let mut view = main_tab_view(1, "peer", TABS);
    let presented = &mut view["windows"][1];
    let layer = &mut presented["layers"][0];
    layer["layer_id"] = json!("presented-tiled");
    let target = json!({"block_id": TARGET, "flavor":"com.superlogical.terminal.shell",
        "creator_name":"com.superlogical.terminal"});
    let sibling = json!({"block_id": ALT, "flavor":"com.superlogical.terminal.shell",
        "creator_name":"com.superlogical.terminal"});
    if floating {
        layer["layout"] = json!({"block_id": ALT});
        layer["blocks"] = json!([sibling]);
        presented["layers"].as_array_mut().unwrap().push(json!({"layer_id":"presented-float", "kind":"floating",
            "layout":{"block_id":TARGET}, "bounds":[0.2,0.2,0.6,0.6], "blocks":[target]}));
    } else {
        layer["blocks"] = json!([target, sibling]);
        layer["layout"] = json!({"split":{"direction":"horizontal", "ratio":0.5,
            "before":{"block_id":TARGET}, "after":{"block_id":ALT}}});
    }
    view
}

fn install_text(ws: &mut Workspace, block: &str) {
    let mut term =
        ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 48, rows: 4, max_scrollback: 1 << 16 })
            .unwrap();
    for number in 0..12 {
        term.vt_write(format!("\x1b]133;A\x07{block} sample {number}\r\n").as_bytes());
    }
    ws.terminals.install_fixture(block, rex_core::pane::Pane::for_terminal(term).unwrap());
}

fn setup_commands(
    owner: WindowHandle<Workspace>,
    cx: &mut App,
    action: &str,
    floating: bool,
) -> (tokio::runtime::Runtime, super::super::super::tests::TestPeer, WindowHandle<PresenterWindow>) {
    setup_scoped_commands(owner, cx, action, floating, false)
}

fn setup_scoped_commands(
    owner: WindowHandle<Workspace>,
    cx: &mut App,
    action: &str,
    floating: bool,
    layer_scope: bool,
) -> (tokio::runtime::Runtime, super::super::super::tests::TestPeer, WindowHandle<PresenterWindow>) {
    owner
        .update(cx, |ws, _, cx| {
            let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
            let mut view = commands_view(floating);
            if layer_scope {
                assert!(floating);
                view["windows"][1]["focused_block_id"] = json!(ALT);
            }
            show_test_snapshot(ws, view);
            for block in [TARGET, "peer-pane"] {
                install_text(ws, block);
            }
            if matches!(action, "pane.clear_terminal" | "pane.reset_terminal") {
                ws.settings.shortcuts.iter_mut().find(|entry| entry.id == action).unwrap().custom_keys =
                    Some(vec!["alt+f6".into()]);
            }
            ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":action}]}));
            let _ = start_ordered_worker(ws, &rt);
            let presenter = if layer_scope {
                ws.open_test_presenter_scope(float_scope(), cx).downcast().unwrap()
            } else {
                present(ws, "presented", cx)
            };
            let token = ws
                .presenters
                .assigned(
                    &ws.presenter_identity(),
                    &if layer_scope { float_scope() } else { Scope::Tab("presented".into()) },
                )
                .unwrap();
            ws.with_surface(SurfaceKey::Presenter(token), |ws| {
                ws.surface.stage_area = Bounds::new(point(px(0.), px(0.)), size(px(640.), px(480.)));
            });
            (rt, peer, presenter)
        })
        .unwrap()
}

fn float_scope() -> Scope {
    Scope::Layer { tab: "presented".into(), layer: "presented-float".into() }
}

fn press(presenter: WindowHandle<PresenterWindow>, cx: &mut App, key: &KeyDownEvent) {
    presenter
        .update(cx, |this, window, cx| {
            this.focus.focus(window, cx);
            assert!(this.shortcut(key, window, cx), "fixture key must be recognized");
        })
        .unwrap();
}

fn admit_surface_submission(
    owner: WindowHandle<Workspace>,
    cx: &mut App,
    rt: &tokio::runtime::Runtime,
    messages: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>,
) {
    let submission = rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(3), messages.recv()).await.unwrap().unwrap()
    });
    assert!(matches!(submission, Msg::SubmitSurface(_)));
    owner.update(cx, |ws, _, cx| ws.on_msg(submission, cx)).unwrap();
}

fn rpc_test(
    name: &str,
    action: &'static str,
    method: &'static str,
    field: &'static str,
    id: &'static str,
    tab_floating: Option<bool>,
    extra: Value,
) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) =
            setup_scoped_commands(owner, cx, action, tab_floating.unwrap_or(true), tab_floating.is_none());
        let mut layout_messages = (method == "session.move_block"
            || (method == "session.set_layer_state" && tab_floating.is_none()))
        .then(|| owner.update(cx, |ws, _, _| start_ordered_worker(ws, &rt)).unwrap());
        let mut messages = (method == "session.new_split").then(|| {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            owner.update(cx, |ws, _, _| ws.msg_tx = tx).unwrap();
            rx
        });
        press(presenter, cx, &binding_press());
        if let Some(messages) = &mut layout_messages {
            let ready = rt.block_on(async {
                let read = next_routing_request(&mut peer).await;
                assert_eq!(read["method"], "session.view");
                answer_request(&mut peer, &read, commands_view(true)).await;
                next_layout_ready(messages).await
            });
            owner.update(cx, |ws, _, cx| ws.on_msg(ready, cx)).unwrap();
        }
        if let Some(messages) = &mut messages {
            let submission = rt.block_on(async {
                let cwd = next_routing_request(&mut peer).await;
                assert_eq!(cwd["payload"]["block_id"], TARGET, "shell directory source: {cwd}");
                answer_request(&mut peer, &cwd, json!({})).await;
                tokio::time::timeout(std::time::Duration::from_secs(3), async {
                    loop {
                        let msg = messages.recv().await.unwrap();
                        if matches!(msg, Msg::SubmitPresenterSplit(_)) {
                            break msg;
                        }
                    }
                })
                .await
                .expect("prepared split must return to Workspace before submission")
            });
            owner.update(cx, |ws, _, cx| ws.on_msg(submission, cx)).unwrap();
        }
        rt.block_on(async {
            let call = next_routing_request(&mut peer).await;
            assert_eq!(call["method"], method, "{call}");
            if method == "session.new_split" {
                assert!(call["payload"].get("window_id").is_none(), "a split must never use the tab's focus: {call}");
            }
            assert_eq!(call["payload"][field], id, "{call}");
            assert_eq!(call["payload"]["session_id"], "fixture", "{call}");
            for (key, value) in extra.as_object().unwrap() {
                assert_eq!(&call["payload"][key], value, "{call}");
            }
            answer_request(&mut peer, &call, json!({"revision":2,"block_ids":["created"]})).await;
            no_input(&mut peer).await;
        });
    });
}

macro_rules! addressed {
    ($name:ident, $action:literal, $method:literal, $field:literal, $id:expr, $float:expr, $extra:tt) => {
        #[::core::prelude::v1::test]
        fn $name() {
            rpc_test(stringify!($name), $action, $method, $field, $id, $float, json!($extra));
        }
    };
}

addressed!(split_right, "pane.split.right", "session.new_split", "anchor_id", TARGET, Some(false), {"direction":"horizontal"});
addressed!(split_down, "pane.split.down", "session.new_split", "anchor_id", TARGET, Some(false), {"direction":"vertical"});
addressed!(float_pane, "pane.float", "session.float_block", "block_id", TARGET, Some(false), {});
addressed!(dock_pane, "pane.float", "session.move_block", "block_id", TARGET, Some(true), {"anchor_block_id": ALT});
addressed!(minimize_pane, "pane.minimize_floating", "session.set_layer_state", "layer_id", "presented-float", Some(true), {"state":"minimized"});
addressed!(clear_terminal, "pane.clear_terminal", "block.method", "block_id", TARGET, Some(false), {"method":"clear"});
addressed!(reset_terminal, "pane.reset_terminal", "block.method", "block_id", TARGET, Some(false), {"method":"reset"});
addressed!(pane_window_split_right, "pane.split.right", "session.new_split", "anchor_id", TARGET, None, {"direction":"horizontal", "focus":false});
addressed!(pane_window_split_down, "pane.split.down", "session.new_split", "anchor_id", TARGET, None, {"direction":"vertical", "focus":false});
addressed!(pane_window_dock, "pane.float", "session.move_block", "block_id", TARGET, None, {"anchor_block_id": ALT});
addressed!(pane_window_minimize, "pane.minimize_floating", "session.set_layer_state", "layer_id", "presented-float", None, {"state":"minimized"});
addressed!(pane_window_clear, "pane.clear_terminal", "block.method", "block_id", TARGET, None, {"method":"clear"});
addressed!(pane_window_reset, "pane.reset_terminal", "block.method", "block_id", TARGET, None, {"method":"reset"});

async fn next_layout_ready(messages: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>) -> Msg {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let msg = messages.recv().await.expect("layout worker stopped before authorization");
            if matches!(msg, Msg::PresenterLayout(_)) {
                return msg;
            }
        }
    })
    .await
    .expect("layout command must revalidate on the Workspace turn before submission")
}

fn minimize_after_peer_split(name: &str, admit: bool) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) = setup_scoped_commands(owner, cx, "pane.minimize_floating", true, true);
        let mut messages = owner
            .update(cx, |ws, _, _| {
                let messages = start_ordered_worker(ws, &rt);
                ws.ordered_tx
                    .as_ref()
                    .unwrap()
                    .send(Ordered::RemoteCall(ws.accepted_epoch(), "help.all".into(), json!({})))
                    .unwrap_or_else(|_| panic!("fixture queue closed"));
                messages
            })
            .unwrap();
        let blocked = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(blocked["method"], "help.all");
        press(presenter, cx, &binding_press());
        rt.block_on(no_input(&mut peer));

        let mut current = commands_view(true);
        current["revision"] = json!(2);
        let layer = &mut current["windows"][1]["layers"][1];
        assert_eq!(layer["layer_id"], "presented-float");
        layer["layout"] = json!({"split":{"direction":"horizontal", "ratio":0.5,
            "before":{"block_id":TARGET}, "after":{"block_id":"new-peer-pane"}}});
        layer["blocks"].as_array_mut().unwrap().push(json!({"block_id":"new-peer-pane"}));
        if admit {
            owner
                .update(cx, |ws, _, cx| {
                    show_test_snapshot(ws, current.clone());
                    ws.presenters_view_installed();
                    assert_eq!(ws.lent_pane_presenter(TARGET), Some(presenter.read(cx).unwrap().token));
                })
                .unwrap();
        }
        let ready = rt.block_on(async {
            answer_request(&mut peer, &blocked, json!({})).await;
            let read = next_routing_request(&mut peer).await;
            assert_eq!(read["method"], "session.view", "Minimize must read after the blocked request");
            answer_request(&mut peer, &read, current.clone()).await;
            next_layout_ready(&mut messages).await
        });
        owner.update(cx, |ws, _, cx| ws.on_msg(ready, cx)).unwrap();
        rt.block_on(no_input(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn queued_pane_minimize_refuses_a_split_in_the_admitted_view() {
    minimize_after_peer_split("queued_pane_minimize_refuses_a_split_in_the_admitted_view", true);
}

#[::core::prelude::v1::test]
fn queued_pane_minimize_refuses_a_split_only_in_the_fresh_view() {
    minimize_after_peer_split("queued_pane_minimize_refuses_a_split_only_in_the_fresh_view", false);
}

fn delayed_dock(name: &str, change: &'static str, loan: bool) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) = setup_scoped_commands(owner, cx, "pane.float", true, loan);
        let mut messages = owner
            .update(cx, |ws, _, _| {
                let messages = start_ordered_worker(ws, &rt);
                ws.ordered_tx
                    .as_ref()
                    .unwrap()
                    .send(Ordered::RemoteCall(ws.accepted_epoch(), "help.all".into(), json!({})))
                    .unwrap_or_else(|_| panic!("fixture queue closed"));
                messages
            })
            .unwrap();
        let blocked = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(blocked["method"], "help.all");
        press(presenter, cx, &binding_press());
        rt.block_on(no_input(&mut peer));

        let mut current = commands_view(true);
        current["revision"] = json!(2);
        if loan {
            current["windows"][1]["focused_block_id"] = json!(ALT);
        }
        match change {
            "anchor-tab" => {
                let anchor = current["windows"][1]["layers"][0]["blocks"][0].take();
                current["windows"][1]["layers"][0]["blocks"] = json!([]);
                current["windows"][1]["layers"][0]["layout"] = Value::Null;
                current["windows"][2]["layers"][0]["blocks"].as_array_mut().unwrap().push(anchor);
                current["windows"][2]["layers"][0]["layout"] = json!({"block_id":ALT});
            }
            "source-tab" => {
                let layer = current["windows"][1]["layers"].as_array_mut().unwrap().pop().unwrap();
                current["windows"][2]["layers"].as_array_mut().unwrap().push(layer);
            }
            "source-layer" => current["windows"][1]["layers"][1]["layer_id"] = json!("replacement-float"),
            "anchor-layer" => current["windows"][1]["layers"][0]["kind"] = json!("floating"),
            "unchanged" | "local-newer" | "announced-newer" | "connection-changed" => {}
            _ => panic!("unknown Dock fixture"),
        }
        let ready = rt.block_on(async {
            answer_request(&mut peer, &blocked, json!({})).await;
            let read = next_routing_request(&mut peer).await;
            assert_eq!(read["method"], "session.view", "Dock must read after the blocked request");
            assert_eq!(read["payload"]["session_id"], "fixture");
            answer_request(&mut peer, &read, current.clone()).await;
            next_layout_ready(&mut messages).await
        });
        owner
            .update(cx, |ws, _, cx| {
                if change == "local-newer" {
                    let mut newer = commands_view(true);
                    newer["revision"] = json!(3);
                    newer["windows"][1]["layers"][1]["layer_id"] = json!("newer-float");
                    show_test_snapshot(ws, newer);
                } else if change == "announced-newer" {
                    ws.displayed.announce("fixture", 3);
                } else if change == "connection-changed" {
                    crate::workspace::tests::accept_test_later_handshake(ws);
                }
                ws.on_msg(ready, cx);
                // The connection-change case invalidates local evidence, not the fixture socket.
                let connection = ws.installed_control().unwrap().connection();
                ws.ordered_tx
                    .as_ref()
                    .unwrap()
                    .send(Ordered::RemoteCall(connection, "session.list".into(), json!({})))
                    .unwrap_or_else(|_| panic!("fixture queue closed"));
            })
            .unwrap();
        rt.block_on(async {
            let next = next_routing_request(&mut peer).await;
            if change == "unchanged" {
                assert_eq!(next["method"], "session.move_block");
                assert_eq!(next["payload"]["block_id"], TARGET);
                assert_eq!(next["payload"]["anchor_block_id"], ALT);
                answer_request(&mut peer, &next, json!({"revision":3})).await;
                let after = next_routing_request(&mut peer).await;
                assert_eq!(after["method"], "session.list", "Dock must submit only once");
                answer_request(&mut peer, &after, json!({})).await;
            } else {
                assert_eq!(next["method"], "session.list", "a changed Dock target must not submit a move");
                answer_request(&mut peer, &next, json!({})).await;
            }
            no_input(&mut peer).await;
        });
    });
}

#[::core::prelude::v1::test]
fn queued_pane_dock_refuses_anchor_moved_to_another_tab() {
    delayed_dock("queued_pane_dock_refuses_anchor_moved_to_another_tab", "anchor-tab", true);
}

#[::core::prelude::v1::test]
fn queued_tab_dock_refuses_anchor_moved_to_another_tab() {
    delayed_dock("queued_tab_dock_refuses_anchor_moved_to_another_tab", "anchor-tab", false);
}

#[::core::prelude::v1::test]
fn queued_pane_dock_refuses_changed_source_tab() {
    delayed_dock("queued_pane_dock_refuses_changed_source_tab", "source-tab", true);
}

#[::core::prelude::v1::test]
fn queued_pane_dock_refuses_changed_source_layer() {
    delayed_dock("queued_pane_dock_refuses_changed_source_layer", "source-layer", true);
}

#[::core::prelude::v1::test]
fn queued_pane_dock_requires_a_tiled_anchor() {
    delayed_dock("queued_pane_dock_requires_a_tiled_anchor", "anchor-layer", true);
}

#[::core::prelude::v1::test]
fn queued_pane_dock_refuses_a_read_older_than_local_evidence() {
    delayed_dock("queued_pane_dock_refuses_a_read_older_than_local_evidence", "local-newer", true);
}

#[::core::prelude::v1::test]
fn queued_pane_dock_refuses_a_newer_announcement_before_submission() {
    delayed_dock("queued_pane_dock_refuses_a_newer_announcement_before_submission", "announced-newer", true);
}

#[::core::prelude::v1::test]
fn queued_pane_dock_refuses_changed_connection_evidence() {
    delayed_dock("queued_pane_dock_refuses_changed_connection_evidence", "connection-changed", true);
}

#[::core::prelude::v1::test]
fn queued_pane_dock_submits_once_when_targets_still_match() {
    delayed_dock("queued_pane_dock_submits_once_when_targets_still_match", "unchanged", true);
}

#[::core::prelude::v1::test]
fn direction_waits_for_reply_and_admitted_focus() {
    with_presenter_test("direction_waits_for_reply_and_admitted_focus", |owner, cx| {
        let (rt, mut peer, presenter) = setup_commands(owner, cx, "pane.focus.right", false);
        let mut messages = owner.update(cx, |ws, _, _| start_ordered_worker(ws, &rt)).unwrap();
        press(presenter, cx, &binding_press());
        admit_surface_submission(owner, cx, &rt, &mut messages);
        let first = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(first["method"], "session.focus_block");
        assert_eq!(first["payload"], json!({"session_id":"fixture", "block_id":ALT}));
        press(presenter, cx, &binding_press());
        rt.block_on(async {
            no_input(&mut peer).await;
            answer_request(&mut peer, &first, json!({"revision":2})).await;
        });
        press(presenter, cx, &binding_press());
        rt.block_on(no_input(&mut peer));
        assert!(messages.try_recv().is_err());
        owner
            .update(cx, |ws, _, _| {
                let mut next = commands_view(false);
                next["windows"][1]["focused_block_id"] = json!(ALT);
                next["revision"] = json!(2);
                show_test_snapshot(ws, next);
            })
            .unwrap();
        press(presenter, cx, &binding_press());
        admit_surface_submission(owner, cx, &rt, &mut messages);
        let next = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(next["method"], "session.focus_block");
        assert_eq!(next["payload"]["block_id"], TARGET);
    });
}

#[::core::prelude::v1::test]
fn pane_window_direction_starts_at_server_focus_only_inside_its_layer() {
    with_presenter_test("pane_window_direction_starts_at_server_focus_only_inside_its_layer", |owner, cx| {
        let (rt, mut peer, presenter) = setup_scoped_commands(owner, cx, "pane.focus.left", true, true);
        let mut messages = owner.update(cx, |ws, _, _| start_ordered_worker(ws, &rt)).unwrap();
        let right = "right";
        let mut view = commands_view(true);
        let float = &mut view["windows"][1]["layers"][1];
        float["blocks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"block_id": right, "flavor":"com.superlogical.terminal.shell"}));
        float["layout"] = json!({"split":{"direction":"horizontal", "ratio":0.5,
            "before":{"block_id":TARGET}, "after":{"block_id":right}}});
        view["revision"] = json!(2);
        view["windows"][1]["focused_block_id"] = json!(right);
        owner.update(cx, |ws, _, _| show_test_snapshot(ws, view.clone())).unwrap();
        press(presenter, cx, &binding_press());
        rt.block_on(no_input(&mut peer));

        // Focus in a tiled pane of the same tab is not an origin either.
        view["active_window_id"] = json!("presented");
        view["windows"][1]["focused_block_id"] = json!(ALT);
        view["revision"] = json!(3);
        owner.update(cx, |ws, _, _| show_test_snapshot(ws, view.clone())).unwrap();
        press(presenter, cx, &binding_press());
        rt.block_on(no_input(&mut peer));

        view["windows"][1]["focused_block_id"] = json!(right);
        view["revision"] = json!(4);
        owner.update(cx, |ws, _, _| show_test_snapshot(ws, view)).unwrap();
        press(presenter, cx, &binding_press());
        admit_surface_submission(owner, cx, &rt, &mut messages);
        let call = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(call["method"], "session.focus_block");
        assert_eq!(call["payload"]["block_id"], TARGET);
    });
}

#[::core::prelude::v1::test]
fn a_named_local_pane_in_the_pinned_main_window_needs_no_extra_frame() {
    let name = "a_named_local_pane_in_the_pinned_main_window_needs_no_extra_frame";
    with_presenter_test(name, |owner, cx| {
        let (rt, mut peer, _presenter) = setup_commands(owner, cx, "pane.paste", false);
        owner
            .update(cx, |ws, _, _| {
                install_text(ws, "main-pane");
                ws.terminals.set_size_presenters(Default::default());
                assert!(ws.main_stage_requires_address());
                assert_eq!(ws.stage_focused_block(), Some("peer-pane"));
            })
            .unwrap();
        cx.update_window(owner.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        let mut reply = owner
            .update(cx, |ws, _, _| {
                ws.submit_focus(rex_core::session::FocusRequest::Block("main-pane".into()));
                ws.local_pane_focus.as_ref().unwrap().revision.clone()
            })
            .unwrap();
        rt.block_on(async {
            let focus = next_routing_request(&mut peer).await;
            assert_eq!(focus["method"], "session.focus_block");
            assert_eq!(focus["payload"]["block_id"], "main-pane");
            answer_request(&mut peer, &focus, json!({"revision":2})).await;
            tokio::time::timeout(std::time::Duration::from_secs(2), reply.changed()).await.unwrap().unwrap();
        });
        owner
            .update(cx, |ws, _, _| {
                assert!(ws.apply_view(main_tab_view(2, "main", TABS)));
                assert!(ws.displayed.awaiting_view_paint());
            })
            .unwrap();
        cx.update_window(owner.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        assert!(!owner.read(cx).unwrap().displayed.awaiting_view_paint());
    });
}

// Both windows may resize panes as their new frames settle.
async fn next_input(peer: &mut super::super::super::tests::TestPeer) -> Value {
    loop {
        let req = next_routing_request(peer).await;
        match req["method"].as_str() {
            Some("session.own_block") => assert_eq!(req["payload"]["mode"], "take"),
            Some("block.method") if req["payload"]["method"] == "resize" => {}
            _ => return req,
        }
        answer_request(peer, &req, json!({})).await;
    }
}

async fn expect_no_input(peer: &mut super::super::super::tests::TestPeer) {
    let result = tokio::time::timeout(std::time::Duration::from_millis(100), next_input(peer)).await;
    assert!(result.is_err(), "unexpected input: {result:?}");
}

#[::core::prelude::v1::test]
fn presenter_keys_and_paste_wait_for_its_own_paint_after_peer_focus_moves() {
    let name = "presenter_keys_and_paste_wait_for_its_own_paint_after_peer_focus_moves";
    with_test_clipboard_workspace(module_path!(), name, |owner, app| {
        let (rt, mut peer, presenter) = app.update(|cx| {
            let (rt, peer, presenter) = setup_commands(owner, cx, "pane.paste", false);
            owner
                .update(cx, |ws, _, _| {
                    install_text(ws, ALT);
                    ws.terminals.set_size_presenters(Default::default());
                })
                .unwrap();
            presenter.update(cx, |_, window, _| window.activate_window()).unwrap();
            (rt, peer, presenter)
        });
        app.run_until_parked();
        let type_and_paste = |cx: &mut App, text: &str| {
            presenter
                .update(cx, |this, window, cx| {
                    this.focus.focus(window, cx);
                    assert!(window.is_window_active());
                    this.key_down(
                        &KeyDownEvent {
                            keystroke: Keystroke::parse("f5").unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        },
                        window,
                        cx,
                    );
                })
                .unwrap();
            cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
            press(presenter, cx, &binding_press());
        };
        app.update(|cx| {
            cx.update_window(presenter.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            assert_eq!(presenter.read(cx).unwrap().input_target(cx).unwrap().block, TARGET);
            owner
                .update(cx, |ws, _, _| {
                    let mut view = commands_view(false);
                    view["revision"] = json!(2);
                    view["windows"][1]["focused_block_id"] = json!(ALT);
                    show_test_snapshot(ws, view);
                    ws.presenters_view_installed();
                    ws.terminals.set_size_presenters(Default::default());
                })
                .unwrap();
            cx.update_window(owner.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            assert!(presenter.read(cx).unwrap().input_target(cx).is_none());
            type_and_paste(cx, "before");
        });
        app.run_until_parked();
        rt.block_on(expect_no_input(&mut peer));
        app.update(|cx| {
            cx.update_window(presenter.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            assert!(presenter.read(cx).unwrap().input_target(cx).is_none());
            type_and_paste(cx, "queued");
            cx.update_window(owner.into(), |_, window, cx| {
                window.simulate_next_frame(cx);
                window.simulate_next_frame(cx);
            })
            .unwrap();
            assert!(presenter.read(cx).unwrap().input_target(cx).is_none());
            cx.update_window(presenter.into(), |_, window, cx| {
                assert!(window.simulate_next_frame(cx) > 0);
                window.draw(cx).clear(cx);
            })
            .unwrap();
            assert!(presenter.read(cx).unwrap().input_target(cx).is_none());
            type_and_paste(cx, "during");
        });
        app.run_until_parked();
        rt.block_on(expect_no_input(&mut peer));
        app.update(|cx| {
            cx.update_window(presenter.into(), |_, window, cx| assert!(window.simulate_next_frame(cx) > 0)).unwrap();
            assert_eq!(presenter.read(cx).unwrap().input_target(cx).unwrap().block, ALT);
            type_and_paste(cx, "after");
        });
        app.run_until_parked();
        rt.block_on(async {
            let key = next_input(&mut peer).await;
            assert_eq!(key["method"], "client.key", "{key}");
            assert_eq!(key["payload"]["block_id"], ALT);
            assert_eq!(key["payload"]["key"]["key"], "f5");
            answer_request(&mut peer, &key, json!({"handled":false})).await;
            let paste = next_input(&mut peer).await;
            assert_eq!(paste["method"], "block.method", "{paste}");
            assert_eq!(paste["payload"]["method"], "write");
            assert_eq!(paste["payload"]["block_id"], ALT);
            assert_eq!(paste["payload"]["args"]["data"], "after");
            answer_request(&mut peer, &paste, json!({})).await;
            expect_no_input(&mut peer).await;
        });
    });
}

#[::core::prelude::v1::test]
fn paste_names_the_presenters_block() {
    paste_names_block("paste_names_the_presenters_block", false);
}

#[::core::prelude::v1::test]
fn paste_names_the_pane_window_block() {
    paste_names_block("paste_names_the_pane_window_block", true);
}

fn paste_names_block(name: &str, loan: bool) {
    with_test_clipboard_workspace(module_path!(), name, move |owner, app| {
        let (rt, mut peer) = app.update(|cx| {
            let (rt, peer, presenter) = setup_scoped_commands(owner, cx, "pane.paste", loan, loan);
            owner
                .update(cx, |ws, _, _| {
                    // Running the clipboard task can also draw a frame. This probe only models input RPCs.
                    ws.terminals.set_size_presenters(Default::default());
                })
                .unwrap();
            cx.write_to_clipboard(ClipboardItem::new_string("Lab paste".into()));
            press(presenter, cx, &binding_press());
            (rt, peer)
        });
        app.run_until_parked();
        let request = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(request["method"], "block.method");
        assert_eq!(request["payload"]["method"], "write");
        assert_eq!(request["payload"]["block_id"], TARGET);
        rt.block_on(no_input(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn copy_block_id_from_the_pane_window_terminal_menu() {
    use crate::contextmenu::Entry;

    with_presenter_test("copy_block_id_from_the_pane_window_terminal_menu", |owner, cx| {
        let (_rt, _peer, presenter) = setup_scoped_commands(owner, cx, "pane.copy_id", true, true);
        owner
            .update(cx, |ws, _, cx| {
                ws.take_keymap(&json!({"bindings":[
                    {"keys":["enter"],"action":crate::commands::RESTORE_TAB_WINDOW_ACTION},
                    {"keys":["down", "alt+f6"],"action":crate::commands::RESTORE_TAB_WINDOW_ACTION},
                ]}));
                let token = ws.lent_pane_presenter(TARGET).unwrap();
                ws.with_surface(SurfaceKey::Presenter(token), |ws| {
                    ws.open_context_menu(ws.terminal_menu(TARGET), Some(TARGET.into()), Default::default(), cx);
                    let menu = ws.surface.menu.as_mut().unwrap();
                    let terminal = menu
                        .entries
                        .iter()
                        .position(|row| matches!(row, Entry::Item(item) if item.label.as_ref() == "Terminal"))
                        .unwrap();
                    assert!(menu.enter_submenu(terminal));
                    let rename = (0..menu.entries.len()).find(|&i| menu.pick(i) == Some(Command::RenamePane)).unwrap();
                    assert_eq!(menu.pick(rename + 1), Some(Command::CopyPaneId));
                    menu.hover(rename);
                })
                .unwrap();
            })
            .unwrap();
        for key in ["down", "enter"] {
            press(presenter, cx, &KeyDownEvent { keystroke: Keystroke::parse(key).unwrap(), ..binding_press() });
        }
        press(
            presenter,
            cx,
            &KeyDownEvent { keystroke: Keystroke::parse("enter").unwrap(), is_held: true, ..binding_press() },
        );
        assert_eq!(cx.read_from_clipboard().unwrap().text().as_deref(), Some(TARGET));
        assert_eq!(owner.read(cx).unwrap().toast.as_ref().unwrap().text.as_ref(), "Copied block ID");
        presenter
            .update(cx, |this, window, cx| {
                assert!(!this.shortcut(&binding_press(), window, cx), "Down left a prefix in the keymap");
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn an_open_menu_takes_the_repeats_of_a_scoped_key() {
    with_presenter_test("an_open_menu_takes_the_repeats_of_a_scoped_key", |owner, cx| {
        let (_rt, _peer, presenter) = setup_scoped_commands(owner, cx, "pane.copy_id", true, true);
        let selected = |cx: &mut App| {
            owner
                .update(cx, |ws, _, _| {
                    let token = ws.lent_pane_presenter(TARGET).unwrap();
                    ws.surface_for(SurfaceKey::Presenter(token)).unwrap().menu.as_ref().unwrap().selected
                })
                .unwrap()
        };
        owner
            .update(cx, |ws, _, cx| {
                let token = ws.lent_pane_presenter(TARGET).unwrap();
                ws.with_surface(SurfaceKey::Presenter(token), |ws| {
                    ws.open_context_menu(ws.terminal_menu(TARGET), Some(TARGET.into()), Default::default(), cx);
                })
                .unwrap();
            })
            .unwrap();
        assert_eq!(selected(cx), None);
        presenter
            .update(cx, |this, window, cx| {
                let down =
                    KeyDownEvent { keystroke: Keystroke::parse("down").unwrap(), is_held: true, ..binding_press() };
                assert!(this.shortcut(&down, window, cx));
            })
            .unwrap();
        assert!(selected(cx).is_some());
    });
}

#[::core::prelude::v1::test]
fn copy_reads_only_the_presenters_selection() {
    copy_reads_selection("copy_reads_only_the_presenters_selection", false);
}

#[::core::prelude::v1::test]
fn copy_reads_only_the_pane_window_selection() {
    copy_reads_selection("copy_reads_only_the_pane_window_selection", true);
}

fn copy_reads_selection(name: &str, loan: bool) {
    with_test_clipboard_workspace(module_path!(), name, move |owner, app| {
        let (rt, mut peer) = app.update(|cx| {
            let (rt, peer, presenter) = setup_scoped_commands(owner, cx, "pane.copy", loan, loan);
            owner
                .update(cx, |ws, _, _| {
                    // The request assertion covers Copy, not ownership from sizing a painted frame.
                    ws.terminals.set_size_presenters(Default::default());
                    for pane in [TARGET, "peer-pane"] {
                        assert!(ws.terminals.present(pane).unwrap().select_all());
                    }
                })
                .unwrap();
            press(presenter, cx, &binding_press());
            let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
            assert!(copied.contains(TARGET) && !copied.contains("peer-pane"));
            (rt, peer)
        });
        rt.block_on(no_input(&mut peer));
    });
}

fn close_once(name: &str, pane: bool, main_first: bool) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) =
            setup_commands(owner, cx, if pane { "pane.close" } else { "client.tab.close" }, false);
        let main = |cx: &mut App| {
            owner
                .update(cx, |ws, _, cx| {
                    if pane {
                        let token = ws.presented_tab("presented").unwrap();
                        ws.with_surface(SurfaceKey::Presenter(token), |ws| {
                            ws.activate_presented_header(
                                &crate::header::BtnHit {
                                    btn: crate::header::HeaderBtn::Close,
                                    bounds: Bounds::default(),
                                    block: TARGET.into(),
                                    key: TARGET.into(),
                                    float: false,
                                    enabled: true,
                                },
                                cx,
                            );
                        });
                    } else {
                        ws.command(Command::CloseTab("presented".into()), cx);
                    }
                })
                .unwrap()
        };
        if main_first {
            main(cx);
        } else {
            press(presenter, cx, &binding_press());
        }
        let attach = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(attach["method"], "session.attach", "{attach}");
        main(cx);
        press(presenter, cx, &binding_press());
        rt.block_on(async {
            answer_request(&mut peer, &attach, json!({"view":commands_view(false)})).await;
            let close = next_routing_request(&mut peer).await;
            assert_eq!(close["method"], if pane { "block.close" } else { "session.close_window" }, "{close}");
            assert_eq!(close["payload"]["undoable_for_secs"], 60);
            assert_eq!(
                close["payload"][if pane { "block_id" } else { "window_id" }],
                if pane { TARGET } else { "presented" }
            );
            answer_request(&mut peer, &close, json!({})).await;
            // Repeated commands from either surface must not enqueue another close.
            no_input(&mut peer).await;
        });
        if !pane {
            main(cx);
            rt.block_on(no_input(&mut peer));
        }
    });
}

#[::core::prelude::v1::test]
fn tab_close_once_from_presenter() {
    close_once("tab_close_once_from_presenter", false, false);
}
#[::core::prelude::v1::test]
fn tab_close_once_from_main() {
    close_once("tab_close_once_from_main", false, true);
}
#[::core::prelude::v1::test]
fn pane_close_sends_once_when_presenter_shortcut_is_first() {
    close_once("pane_close_sends_once_when_presenter_shortcut_is_first", true, false);
}
#[::core::prelude::v1::test]
fn pane_close_sends_once_when_presenter_header_is_first() {
    close_once("pane_close_sends_once_when_presenter_header_is_first", true, true);
}

#[::core::prelude::v1::test]
fn suspended_presenter_cannot_queue_close_session() {
    with_presenter_test("suspended_presenter_cannot_queue_close_session", |owner, cx| {
        let (rt, mut peer, presenter) = setup_commands(owner, cx, "session.close", false);
        owner.update(cx, |ws, _, cx| ws.presenters_transition(Transition::Lost, cx)).unwrap();
        press(presenter, cx, &binding_press());
        rt.block_on(no_input(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn presenter_close_session_rechecks_its_tab_in_the_ordered_preflight() {
    with_presenter_test("presenter_close_session_rechecks_its_tab_in_the_ordered_preflight", |owner, cx| {
        let (rt, mut peer, presenter) = setup_commands(owner, cx, "session.close", false);
        press(presenter, cx, &binding_press());
        rt.block_on(async {
            let attach = next_routing_request(&mut peer).await;
            assert_eq!(attach["method"], "session.attach");
            let view = main_tab_view(2, "main", &["main"]);
            answer_request(&mut peer, &attach, json!({"view":view})).await;
            let read = next_routing_request(&mut peer).await;
            assert_eq!(read["method"], "session.view", "a refused close may refresh, but must not destroy");
            answer_request(&mut peer, &read, json!({"view":view})).await;
            no_input(&mut peer).await;
        });
    });
}

#[::core::prelude::v1::test]
fn only_a_confirmed_pane_restore_releases_the_presenter_close_guard() {
    with_presenter_test("only_a_confirmed_pane_restore_releases_the_presenter_close_guard", |owner, cx| {
        let (_rt, _peer, _presenter) = setup_commands(owner, cx, "pane.close", false);
        owner
            .update(cx, |ws, _, cx| {
                let (tx, mut jobs) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let epoch = ws.accepted_epoch();
                ws.queue_presenter_pane_close(epoch, TARGET);
                assert!(matches!(jobs.try_recv(), Ok(Ordered::Close(..))));
                let mut detached = commands_view(false);
                detached["revision"] = json!(2);
                let window = &mut detached["windows"][1];
                window["focused_block_id"] = json!(ALT);
                window["layers"][0]["layout"] = json!({"block_id":ALT});
                window["layers"][0]["blocks"].as_array_mut().unwrap().remove(0);
                assert!(ws.apply_view(detached));
                let mut reappeared = commands_view(false);
                reappeared["revision"] = json!(3);
                assert!(ws.apply_view(reappeared));
                ws.queue_presenter_pane_close(epoch, TARGET);
                assert!(jobs.try_recv().is_err(), "a detached pane can reappear without Undo Close");

                for (block, may_close) in [(ALT, false), (TARGET, true)] {
                    let undone = super::super::super::close_history::undo_result(Ok(
                        json!({"session_id":"fixture", "block_id":block}),
                    ));
                    ws.finish_undo_close(ws.navigation + 1, undone, cx);
                    ws.queue_presenter_pane_close(epoch, TARGET);
                    assert_eq!(matches!(jobs.try_recv(), Ok(Ordered::Close(..))), may_close);
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn ordinary_tab_can_close_again_after_an_unanswered_undo() {
    use crate::workspace::UndoOutcome;
    use std::time::Duration;

    with_presenter_test("ordinary_tab_can_close_again_after_an_unanswered_undo", |owner, cx| {
        let (rt, mut peer, mut replies) = owner
            .update(cx, |ws, _, _| {
                let (rt, peer) = install_test_terminal_peer_with_short_reply_deadline(ws);
                show_test_snapshot(ws, main_tab_view(1, "main", &TABS[..2]));
                ws.attachments = Some(crate::attachments::Attachments::new(
                    ws.installed_control().unwrap().clone(),
                    ws.accepted_epoch(),
                    ws.shown_id().into(),
                ));
                let replies = start_ordered_worker(ws, &rt);
                (rt, peer, replies)
            })
            .unwrap();
        let close = |cx: &mut App| {
            owner
                .update(cx, |ws, _, _| {
                    ws.close_ordered("session.close_window", json!({"session_id":"fixture", "window_id":"presented"}));
                })
                .unwrap();
        };
        let reply_to_close = |rt: &tokio::runtime::Runtime, peer: &mut super::super::super::tests::TestPeer, r| {
            rt.block_on(async {
                let attach = next_routing_request(peer).await;
                assert_eq!(attach["method"], "session.attach");
                answer_request(peer, &attach, json!({"view":main_tab_view(r, "main", &TABS[..2])})).await;
                let close = next_routing_request(peer).await;
                assert_eq!(close["method"], "session.close_window");
                assert_eq!(close["payload"]["window_id"], "presented");
                answer_request(peer, &close, json!({"revision":r+1})).await;
            });
        };
        close(cx);
        reply_to_close(&rt, &mut peer, 1);
        owner.update(cx, |ws, _, cx| ws.command(Command::UndoClose, cx)).unwrap();
        let unanswered = rt.block_on(async {
            let undo = next_routing_request(&mut peer).await;
            assert_eq!(undo["method"], "client.undo_close");
            tokio::time::timeout(Duration::from_secs(2), replies.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(&unanswered, Msg::UndoFinished { outcome: UndoOutcome::Failed(_), .. }));
        owner
            .update(cx, |ws, _, cx| {
                ws.on_msg(unanswered, cx);
                // The server restored the same ID, but the GUI never saw it missing.
                assert!(ws.apply_view(main_tab_view(3, "main", &TABS[..2])));
            })
            .unwrap();
        close(cx);
        reply_to_close(&rt, &mut peer, 3);
        rt.block_on(no_input(&mut peer));
    });
}

fn bulk_then_presented_close(name: &str, keeper_removed: bool) {
    use crate::closing::{CloseOthers, UndoableClose};

    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) = setup_commands(owner, cx, "client.tab.close", false);
        let tabs = if keeper_removed { TABS } else { &TABS[..2] };
        let before = main_tab_view(2, "main", tabs);
        owner
            .update(cx, |ws, _, _| {
                show_test_snapshot(ws, before.clone());
                let keep = CloseOthers { tab: "main".into(), pane: None };
                assert!(ws.queue_close(UndoableClose::other(
                    (keep, "fixture"),
                    "presented",
                    ws.accepted_epoch(),
                    ws.implicit_end.clone()
                )));
            })
            .unwrap();
        let preflight = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(preflight["method"], "session.attach");
        press(presenter, cx, &binding_press());
        rt.block_on(async {
            let present = main_tab_view(3, "presented", &["presented", "peer"]);
            let absent = main_tab_view(3, "main", &["main"]);
            let bulk_view = if keeper_removed { &present } else { &before };
            answer_request(&mut peer, &preflight, json!({"view": bulk_view})).await;
            if !keeper_removed {
                let close = next_routing_request(&mut peer).await;
                assert_eq!(close["method"], "session.close_window");
                assert_eq!(close["payload"]["window_id"], "presented");
                answer_request(&mut peer, &close, json!({"revision":3})).await;
            }
            let single_preflight = next_routing_request(&mut peer).await;
            assert_eq!(single_preflight["method"], "session.attach");
            let single_view = if keeper_removed { present } else { absent };
            answer_request(&mut peer, &single_preflight, json!({"view": single_view})).await;
            if keeper_removed {
                let close = next_routing_request(&mut peer).await;
                assert_eq!(close["method"], "session.close_window");
                assert_eq!(close["payload"]["window_id"], "presented");
                answer_request(&mut peer, &close, json!({"revision":4})).await;
            }
            no_input(&mut peer).await;
        });
    });
}

#[::core::prelude::v1::test]
fn presented_close_still_sends_when_the_bulk_keep_guard_refuses() {
    bulk_then_presented_close("presented_close_still_sends_when_the_bulk_keep_guard_refuses", true);
}

#[::core::prelude::v1::test]
fn presented_close_preflights_after_bulk_close_but_does_not_resend() {
    bulk_then_presented_close("presented_close_preflights_after_bulk_close_but_does_not_resend", false);
}

#[::core::prelude::v1::test]
fn rename_submits_only_the_presenters_address() {
    rename_submits_only_its_address("rename_submits_only_the_presenters_address", false);
}

#[::core::prelude::v1::test]
fn rename_submits_only_the_pane_window_address() {
    rename_submits_only_its_address("rename_submits_only_the_pane_window_address", true);
}

fn rename_submits_only_its_address(name: &str, loan: bool) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) = setup_scoped_commands(owner, cx, "pane.rename", loan, loan);
        press(presenter, cx, &binding_press());
        let token = presenter.read(cx).unwrap().token;
        let input = owner
            .update(cx, |ws, _, _| {
                assert!(ws.rename.is_none());
                ws.with_surface(SurfaceKey::Presenter(token), |ws| {
                    let rename = ws.stage_rename().unwrap();
                    assert_eq!(rename.target, crate::rename::Target::Pane(TARGET.into()));
                    rename.input.clone()
                })
                .unwrap()
            })
            .unwrap();
        presenter
            .update(cx, |this, window, cx| {
                input.update(cx, |state, cx| state.insert("Lab title", window, cx));
                this.owner
                    .update(cx, |ws, cx| {
                        ws.with_surface(SurfaceKey::Presenter(token), |ws| ws.finish_rename(true, window, cx));
                    })
                    .unwrap();
            })
            .unwrap();
        let call = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(call["method"], "session.set_block_label");
        assert_eq!(call["payload"], json!({"session_id":"fixture", "block_id":TARGET,"label":"Lab title"}));
    });
}

fn local_test(name: &str, action: &'static str, verify: fn(&mut Workspace)) {
    local_scope_test(name, action, verify, false);
}

fn local_scope_test(name: &str, action: &'static str, verify: fn(&mut Workspace), loan: bool) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) = setup_scoped_commands(owner, cx, action, loan, loan);
        if matches!(action, "client.scroll.page_down" | "client.scroll.bottom" | "client.prompt.next") {
            owner
                .update(cx, |ws, _, _| {
                    let mut pane = ws.terminals.present(TARGET).unwrap();
                    if action == "client.scroll.page_down" {
                        pane.scroll_page(true);
                    } else if action == "client.prompt.next" {
                        pane.jump_prompt(true);
                    } else {
                        pane.scroll_edge(true);
                    }
                    assert!(pane.pane.scrolled().is_some());
                })
                .unwrap();
        }
        press(presenter, cx, &binding_press());
        let token = presenter.read(cx).unwrap().token;
        owner
            .update(cx, |ws, _, _| {
                assert!(ws.terminals.get("peer-pane").unwrap().pane.scrolled().is_none());
                assert!(ws.terminals.get("peer-pane").unwrap().pane.selection_text().is_none());
                assert!(ws.surface.find.is_none());
                ws.with_surface(SurfaceKey::Presenter(token), verify).unwrap();
            })
            .unwrap();
        rt.block_on(no_input(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn find_opens_on_presenters_pane() {
    local_test("find_opens_on_presenters_pane", "client.find.open", |ws| {
        assert_eq!(ws.active_find().unwrap().block, TARGET)
    });
}
#[::core::prelude::v1::test]
fn detached_find_stays_legible_through_contrast_toggles() {
    detached_field_stays_legible("detached_find_stays_legible_through_contrast_toggles", false);
}

#[::core::prelude::v1::test]
fn detached_rename_stays_legible_through_contrast_toggles() {
    detached_field_stays_legible("detached_rename_stays_legible_through_contrast_toggles", true);
}

fn detached_field_stays_legible(name: &str, rename: bool) {
    use gpui_kit::component::Theme as ComponentTheme;

    use crate::{desktop_a11y::SystemContrast, settings::ColorScheme, themes::contrast_ratio};

    with_test_clipboard_workspace(module_path!(), name, move |owner, app| {
        let paper = Theme::paper();
        let (_rt, _peer, presenter) = app.update(|cx| {
            owner
                .update(cx, |ws, _, cx| {
                    ws.settings.color_scheme = ColorScheme::Dark;
                    ws.settings.theme_dark = Some("Paper".into());
                    ws.settings.tint_with_theme = true;
                    ws.motion = crate::motion::Style::Off;
                    ws.set_theme(paper.clone(), cx);
                })
                .unwrap();
            let action = if rename { "pane.rename" } else { "client.find.open" };
            setup_scoped_commands(owner, cx, action, true, true)
        });
        let input = app.update(|cx| {
            presenter.update(cx, |_, window, _| window.activate_window()).unwrap();
            cx.update_window(presenter.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            press(presenter, cx, &binding_press());
            let token = presenter.read(cx).unwrap().token;
            owner
                .update(cx, |ws, _, _| {
                    ws.with_surface(SurfaceKey::Presenter(token), |ws| {
                        if rename {
                            ws.stage_rename().unwrap().input.clone()
                        } else {
                            ws.active_find().unwrap().input.clone()
                        }
                    })
                    .unwrap()
                })
                .unwrap()
        });
        app.update(|cx| {
            presenter
                .update(cx, |_, window, cx| {
                    input.update(cx, |state, cx| state.replace("Lab sample", window, cx));
                })
                .unwrap()
        });
        for high in [false, true, false] {
            app.update(|cx| SystemContrast::publish(high, cx));
            app.update(|cx| {
                cx.update_window(presenter.into(), |root, window, cx| {
                    window.draw(cx).clear(cx);
                    assert!(input.read(cx).focus_handle(cx).is_focused(window));
                    assert_eq!(input.read(cx).value().as_ref(), "Lab sample");
                    let painter = root.downcast::<PresenterWindow>().unwrap();
                    assert_eq!(painter.read(cx).theme, paper, "the presenter strip and terminal keep their theme");
                    let scale = window.scale_factor();
                    let quads = window.painted_quads();
                    let strip_height = px(crate::chrome::TITLE_H).scale(scale);
                    assert!(
                        quads.iter().any(|q| {
                            q.bounds.size.height == strip_height && q.background.as_solid() == Some(color(paper.chrome))
                        }),
                        "the title strip keeps its normal background"
                    );
                    assert!(
                        quads.iter().any(|q| {
                            q.bounds.size.height > strip_height && q.background.as_solid() == Some(color(paper.bg))
                        }),
                        "the presenter keeps its terminal backdrop"
                    );
                    let (height, radius) = if rename { (30.0, 8.0) } else { (crate::chrome::FIND_BAR_H, 10.0) };
                    let quad = quads
                        .iter()
                        .find(|q| {
                            q.bounds.size.height == px(height).scale(scale)
                                && q.corner_radii.top_left == px(radius).scale(scale)
                                && q.background.as_solid().is_some_and(|c| c.a == 1.0)
                        })
                        .expect("painted overlay card");
                    let rgb = |c: Hsla| u32::from(c.to_rgb()) >> 8;
                    let ground = rgb(quad.background.as_solid().unwrap());
                    let ink = rgb(ComponentTheme::global(cx).colors.foreground);
                    assert!(contrast_ratio(ink, ground) >= 7.0, "contrast={high}: #{ink:06x} on #{ground:06x}");
                    assert_eq!(ground, if high { 0x202020 } else { paper.raised });
                    assert_eq!(ink, if high { 0xffffff } else { paper.text });
                })
                .unwrap()
            });
        }
    });
}

#[::core::prelude::v1::test]
fn find_next_opens_on_presenters_pane() {
    local_test("find_next_opens_on_presenters_pane", "client.find.next", |ws| {
        assert_eq!(ws.active_find().unwrap().block, TARGET);
    });
}

#[::core::prelude::v1::test]
fn find_previous_opens_on_presenters_pane() {
    local_test("find_previous_opens_on_presenters_pane", "client.find.previous", |ws| {
        assert_eq!(ws.active_find().unwrap().block, TARGET);
    });
}

#[::core::prelude::v1::test]
fn select_all_selects_only_presenters_pane() {
    local_test("select_all_selects_only_presenters_pane", "pane.select_all", |ws| {
        let text = ws.terminals.get(TARGET).unwrap().pane.selection_text().unwrap();
        assert!(text.contains(TARGET), "{text}");
    });
}

macro_rules! scroll {
    ($name:ident,$action:literal) => {
        #[::core::prelude::v1::test]
        fn $name() {
            local_test(stringify!($name), $action, |ws| {
                assert!(ws.terminals.get(TARGET).unwrap().pane.scrolled().is_some())
            });
        }
    };
}
scroll!(scroll_page, "client.scroll.page_up");
scroll!(scroll_edge, "client.scroll.top");
scroll!(jump_prompt, "client.prompt.previous");

/// The counted scrolls have no key of their own, so Remote Control is how
/// they reach a presented pane.
fn remote_scroll_test(name: &str, cmd: Command) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) = setup_scoped_commands(owner, cx, "client.scroll.page_up", false, false);
        let token = presenter.read(cx).unwrap().token;
        owner
            .update(cx, |ws, _, cx| {
                assert!(matches!(ws.perform_on_presented_pane(&cmd, TARGET, cx), Some(Ok(()))));
                assert!(ws.terminals.get("peer-pane").unwrap().pane.scrolled().is_none());
                ws.with_surface(SurfaceKey::Presenter(token), |ws| {
                    assert!(ws.terminals.get(TARGET).unwrap().pane.scrolled().is_some());
                })
                .unwrap();
            })
            .unwrap();
        rt.block_on(no_input(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn remote_scroll_lines_scrolls_presenters_pane() {
    remote_scroll_test("remote_scroll_lines_scrolls_presenters_pane", Command::ScrollLines(-3));
}

#[::core::prelude::v1::test]
fn remote_scroll_pages_scrolls_presenters_pane() {
    remote_scroll_test("remote_scroll_pages_scrolls_presenters_pane", Command::ScrollPages(-500));
}

#[::core::prelude::v1::test]
fn scroll_bottom_button_uses_the_presented_pane() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "scroll_bottom_button_uses_the_presented_pane",
        |owner, main| {
            let app = &mut main.cx;
            let (rt, mut peer, presenter) = app.update(|cx| setup_commands(owner, cx, "client.scroll.top", false));
            app.update(|cx| {
                presenter.update(cx, |_, window, _| window.activate_window()).unwrap();
                press(presenter, cx, &binding_press());
            });
            app.run_until_parked();
            let mut view = VisualTestContext::from_window(presenter.into(), app);
            view.update(|window, cx| window.draw(cx).clear(cx));
            let button = view.debug_bounds("scroll-bottom:presented-pane").unwrap();
            view.simulate_click(button.center(), Modifiers::default());
            view.update(|window, cx| window.draw(cx).clear(cx));
            assert!(view.debug_bounds("scroll-bottom:presented-pane").is_none());
            view.read(|cx| {
                let ws = owner.read(cx).unwrap();
                assert!(ws.terminals.get(TARGET).unwrap().pane.scrolled().is_none());
                assert!(ws.terminals.get("peer-pane").unwrap().pane.scrolled().is_none());
            });
            rt.block_on(expect_no_input(&mut peer));
        },
    );
}

#[::core::prelude::v1::test]
fn touchpad_coast_only_moves_the_presented_history() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "touchpad_coast_only_moves_the_presented_history",
        |owner, main| {
            let app = &mut main.cx;
            let (rt, mut peer, presenter) = app.update(|cx| setup_commands(owner, cx, "client.scroll.page_up", false));
            app.update(|cx| presenter.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.run_until_parked();
            let mut view = VisualTestContext::from_window(presenter.into(), app);
            let position = app.update(|cx| {
                let key = SurfaceKey::Presenter(presenter.read(cx).unwrap().token);
                cx.update_window(presenter.into(), |_, window, cx| {
                    assert!(window.is_window_active());
                    window.draw(cx).clear(cx);
                })
                .unwrap();
                owner
                    .update(cx, |ws, _, _| {
                        ws.motion = crate::motion::Style::Natural;
                        ws.with_surface(key, |ws| {
                            ws.surface.window_active = true;
                            ws.surface.painted_grids[TARGET].cell_center(1, 1)
                        })
                        .unwrap()
                    })
                    .unwrap()
            });
            let offset = |cx: &App| {
                let ws = owner.read(cx).unwrap();
                assert!(ws.terminals.get("peer-pane").unwrap().pane.scrolled().is_none());
                let term = ws.terminals.get(TARGET).unwrap();
                assert_eq!(term.fraction_bits(), 0);
                term.pane.terminal().unwrap().scrollbar().unwrap().offset
            };
            let initial = view.read(offset);
            for (phase, dy) in [(TouchPhase::Started, 12.), (TouchPhase::Moved, 12.), (TouchPhase::Ended, 0.)] {
                with_finger_pointer_scroll(|| {
                    view.simulate_event(ScrollEvent {
                        position,
                        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                        source: ScrollSource::Pointer,
                        modifiers: Default::default(),
                        touch_phase: phase,
                    })
                });
            }
            let lift = view.read(offset);
            assert!(lift < initial);
            view.executor().advance_clock(std::time::Duration::from_millis(80));
            view.update(|window, cx| window.simulate_next_frame(cx));
            assert!(view.read(offset) < lift);
            rt.block_on(expect_no_input(&mut peer));
        },
    );
}

macro_rules! back_to_live {
    ($name:ident,$action:literal) => {
        #[::core::prelude::v1::test]
        fn $name() {
            local_test(stringify!($name), $action, |ws| {
                assert!(ws.terminals.get(TARGET).unwrap().pane.scrolled().is_none())
            });
        }
    };
}
back_to_live!(scroll_page_down, "client.scroll.page_down");
back_to_live!(scroll_bottom, "client.scroll.bottom");
back_to_live!(jump_next_prompt, "client.prompt.next");

#[::core::prelude::v1::test]
fn restore_shortcut_only_restores_its_own_assignment() {
    use crate::commands::RESTORE_TAB_WINDOW_ACTION;
    with_presenter_test("restore_shortcut_only_restores_its_own_assignment", |owner, cx| {
        let (rt, mut peer, pane) = setup_scoped_commands(owner, cx, RESTORE_TAB_WINDOW_ACTION, true, true);
        let tab = owner
            .update(cx, |ws, _, cx| {
                let tab = present(ws, "peer", cx);
                ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":RESTORE_TAB_WINDOW_ACTION,
                "args":{"window_id":"peer"}}]}));
                tab
            })
            .unwrap();
        press(pane, cx, &binding_press());
        assert!(pane.read(cx).is_ok(), "explicit tab address must not restore the pane");
        assert!(tab.read(cx).is_ok(), "an addressed shortcut in the pane must not restore another window");
        owner
            .update(cx, |ws, _, _| {
                ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":RESTORE_TAB_WINDOW_ACTION}]}));
            })
            .unwrap();
        press(pane, cx, &binding_press());
        assert!(pane.read(cx).is_err());
        assert!(tab.read(cx).is_ok());
        assert!(owner.read(cx).unwrap().lent_pane_presenter(TARGET).is_none());
        let pane: WindowHandle<PresenterWindow> =
            owner.update(cx, |ws, _, cx| ws.open_test_presenter_scope(float_scope(), cx).downcast().unwrap()).unwrap();
        press(tab, cx, &binding_press());
        assert!(tab.read(cx).is_err());
        assert!(pane.read(cx).is_ok());
        assert!(owner.read(cx).unwrap().presented_tab("peer").is_none());
        rt.block_on(no_input(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn disallowed_shortcuts_and_lua_sequences_send_nothing() {
    disallowed_shortcuts("disallowed_shortcuts_and_lua_sequences_send_nothing", false);
}

#[::core::prelude::v1::test]
fn disallowed_pane_window_shortcuts_send_nothing() {
    disallowed_shortcuts("disallowed_pane_window_shortcuts_send_nothing", true);
}

macro_rules! local_loan {
    ($name:ident, $action:literal, $check:expr) => {
        #[::core::prelude::v1::test]
        fn $name() {
            local_scope_test(stringify!($name), $action, $check, true);
        }
    };
}

local_loan!(pane_window_find, "client.find.open", |ws| assert_eq!(ws.active_find().unwrap().block, TARGET));
local_loan!(pane_window_find_next, "client.find.next", |ws| assert_eq!(ws.active_find().unwrap().block, TARGET));
local_loan!(pane_window_find_previous, "client.find.previous", |ws| assert_eq!(
    ws.active_find().unwrap().block,
    TARGET
));
local_loan!(pane_window_select_all, "pane.select_all", |ws| {
    assert!(ws.terminals.get(TARGET).unwrap().pane.selection_text().unwrap().contains(TARGET));
});
local_loan!(pane_window_page_up, "client.scroll.page_up", assert_loan_scrolled);
local_loan!(pane_window_top, "client.scroll.top", assert_loan_scrolled);
local_loan!(pane_window_previous_prompt, "client.prompt.previous", assert_loan_scrolled);
local_loan!(pane_window_page_down, "client.scroll.page_down", assert_loan_at_bottom);
local_loan!(pane_window_bottom, "client.scroll.bottom", assert_loan_at_bottom);
local_loan!(pane_window_next_prompt, "client.prompt.next", assert_loan_at_bottom);

fn assert_loan_scrolled(ws: &mut Workspace) {
    assert!(ws.terminals.get(TARGET).unwrap().pane.scrolled().is_some());
}

fn assert_loan_at_bottom(ws: &mut Workspace) {
    assert!(ws.terminals.get(TARGET).unwrap().pane.scrolled().is_none());
}

#[::core::prelude::v1::test]
fn pane_window_row_explains_which_panes_cannot_move_out() {
    use crate::contextmenu::Entry;
    with_presenter_test("pane_window_row_explains_which_panes_cannot_move_out", |owner, cx| {
        let (rt, _, _peer) = owner
            .update(cx, |ws, _, cx| {
                let fixture = bootstrap_test_terminal_peer(ws);
                let mut view = commands_view(true);
                let reason = |ws: &Workspace, block| {
                    let item = ws
                        .terminal_menu(block)
                        .into_iter()
                        .find_map(|e| match e {
                            Entry::Item(item) if item.action == Some(Command::ShowPaneWindow) => Some(item),
                            _ => None,
                        })
                        .unwrap();
                    assert!(!item.enabled);
                    item.reason.unwrap()
                };
                view["windows"][1]["layers"][1]["state"] = json!("minimized");
                show_test_snapshot(ws, view.clone());
                assert_eq!(reason(ws, ALT), "Float the pane first");
                assert_eq!(reason(ws, TARGET), "Restore the float first");
                view["revision"] = json!(2);
                let float = &mut view["windows"][1]["layers"][1];
                float["state"] = json!("normal");
                float["layout"] = json!({"split":{"before":{"block_id":TARGET},"after":{"block_id":"other"}}});
                show_test_snapshot(ws, view.clone());
                assert_eq!(reason(ws, TARGET), "Show the floating pane first");
                view["revision"] = json!(3);
                view["windows"][1]["layers"][1]["layout"] = json!({"block_id":TARGET});
                show_test_snapshot(ws, view);
                let pane = ws.open_test_presenter_scope(float_scope(), cx);
                assert_eq!(ws.pane_window_scope(Some(TARGET)), Ok(float_scope()));
                ws.restore_presenter(pane.downcast::<PresenterWindow>().unwrap().read(cx).unwrap().token, cx);
                present(ws, "presented", cx);
                assert_eq!(reason(ws, TARGET), "Restore the tab first");
                fixture
            })
            .unwrap();
        drop(rt);
    });
}

#[::core::prelude::v1::test]
fn pane_window_titles_and_restore_are_scoped_to_each_loan() {
    use std::time::Instant;
    with_presenter_test("pane_window_titles_and_restore_are_scoped_to_each_loan", |owner, cx| {
        owner
            .update(cx, |ws, window, cx| {
                bootstrap_test_display(ws, "fixture", 1);
                let mut view = commands_view(true);
                view["windows"][2]["layers"].as_array_mut().unwrap().push(json!({
                    "layer_id":"other-float", "kind":"floating", "bounds":[0.1,0.1,0.4,0.4],
                    "layout":{"block_id":"other-float-pane"},
                    "blocks":[{"block_id":"other-float-pane","flavor":"com.superlogical.terminal.shell"}]
                }));
                show_test_snapshot(ws, view);
                let first = ws.open_test_presenter_scope(float_scope(), cx).downcast::<PresenterWindow>().unwrap();
                let second = ws
                    .open_test_presenter_scope(Scope::Layer { tab: "peer".into(), layer: "other-float".into() }, cx)
                    .downcast::<PresenterWindow>()
                    .unwrap();
                let (first_token, second_token) = (first.read(cx).unwrap().token, second.read(cx).unwrap().token);
                let loans = ws.pane_window_loans();
                assert_eq!(loans.iter().map(|(_, loan)| loan.token).collect::<Vec<_>>(), [first_token, second_token]);
                assert_eq!(ws.lent_pane_presenter("other-float-pane"), Some(second_token));
                let first_title = first.read(cx).unwrap().label();
                let rev = ws.view_floor();
                ws.on_block_event(
                    2,
                    &json!({
                        "name":"title_changed", "block_id":"other-float-pane", "payload":{"title":"Fresh fixture title"}
                    }),
                    (1, Instant::now(), window),
                    cx,
                );
                assert_eq!(ws.view_floor(), rev);
                assert_eq!(second.read(cx).unwrap().label().as_ref(), "Fresh fixture title");
                assert_eq!(first.read(cx).unwrap().label(), first_title);
                let (tab, loan) = loans[1].clone();
                ws.restore_lent_float(&tab, loan, cx);
                assert!(first.read(cx).is_ok());
                assert!(second.read(cx).is_err());
            })
            .unwrap();
    });
}

fn public_pane_window_menu(revision: &str, expected_enabled: bool, test: &str) {
    use crate::workspace::tests::with_terminal_forward_fixture;
    with_terminal_forward_fixture(module_path!(), test, "/fixture/session.sock", revision, |fixture| {
        let mut view = commands_view(true);
        view["active_window_id"] = json!("presented");
        view["windows"][1]["layers"].as_array_mut().unwrap().push(json!({
            "layer_id":"second-float", "kind":"floating", "bounds":[0.1,0.1,0.3,0.3],
            "layout":{"block_id":"second-pane"},
            "blocks":[{"block_id":"second-pane", "flavor":"com.superlogical.terminal.shell"}]
        }));
        fixture.update(|ws, window, cx| {
            show_test_snapshot(ws, view.clone());
            let area = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
            ws.surface.placement = crate::split::place_window(&view["windows"][1], area, ws.gap());
            assert_eq!(ws.current_control_revision(), Some(revision.parse().unwrap()));
            let menu = |ws: &Workspace, block: &str| {
                let entries = ws.terminal_menu(block);
                let (index, row) = entries
                    .iter()
                    .enumerate()
                    .find_map(|(i, entry)| match entry {
                        crate::contextmenu::Entry::Item(row) if row.action == Some(Command::ShowPaneWindow) => {
                            Some((i, row))
                        }
                        _ => None,
                    })
                    .unwrap();
                (row.enabled, row.reason, index, entries)
            };
            let (enabled, reason, index, entries) = menu(ws, TARGET);
            assert_eq!(enabled, expected_enabled);
            if !enabled {
                assert_eq!(reason, Some("Requires addressed keys"));
                // Even a shortcut that skips disabled menu rows must pass the public guard.
                ws.command_on(TARGET, Command::ShowPaneWindow, window, cx);
                assert!(ws.presenter_windows.handles.is_empty());
                return;
            }
            assert!(menu(ws, "second-pane").0);
            ws.open_context_menu(entries, Some(TARGET.into()), point(px(10.), px(10.)), cx);
            ws.surface.menu.as_mut().unwrap().selected = Some(index);
            let ev = KeyDownEvent {
                keystroke: Keystroke::parse("enter").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            assert!(ws.context_menu_key(&ev, window, cx));
            assert!(ws.lent_pane_presenter(TARGET).is_some());
            assert!(menu(ws, "second-pane").0);
            ws.command_on("second-pane", Command::ShowPaneWindow, window, cx);
            assert_eq!(ws.presenter_windows.handles.len(), 2);
        });
    });
}

#[::core::prelude::v1::test]
fn public_pane_window_menu_opens_an_eligible_float_only() {
    public_pane_window_menu("31", true, "public_pane_window_menu_opens_an_eligible_float_only");
}

#[::core::prelude::v1::test]
fn public_pane_window_menu_and_dispatch_refuse_without_addressed_keys() {
    public_pane_window_menu("29", false, "public_pane_window_menu_and_dispatch_refuse_without_addressed_keys");
}

#[::core::prelude::v1::test]
fn public_pane_and_tab_windows_coexist_with_independent_restore_targets() {
    crate::workspace::tests::with_terminal_forward_fixture(
        module_path!(),
        "public_pane_and_tab_windows_coexist_with_independent_restore_targets",
        "/fixture/session.sock",
        "30",
        |fixture| {
            fixture.update(|ws, window, cx| {
                let mut view = commands_view(true);
                view["active_window_id"] = json!("presented");
                show_test_snapshot(ws, view.clone());
                let area = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                ws.surface.placement = crate::split::place_window(&view["windows"][1], area, ws.gap());
                ws.open_pane_window(Some(TARGET), window, cx).unwrap();
                let pane = ws.lent_pane_presenter(TARGET).unwrap();
                assert_eq!(ws.show_tab_window(Some("presented"), cx), Err("Restore the pane to this tab first."));
                ws.show_tab_window(Some("peer"), cx).unwrap();
                let tab = ws.tab_window_to_restore(None).unwrap();
                assert_ne!(pane, tab);
                assert_eq!(ws.presenter_input_block(pane), Some(TARGET));
                assert_eq!(ws.main_tab_id(), Some("presented"));
                ws.restore_tab_window(None, cx).unwrap();
                assert_eq!(ws.lent_pane_presenter(TARGET), Some(pane));
                assert!(ws.tab_window_to_restore(None).is_none());

                ws.show_tab_window(Some("peer"), cx).unwrap();
                let tab = ws.tab_window_to_restore(None).unwrap();
                let (owner, loan) = ws.pane_window_loans().pop().unwrap();
                ws.restore_lent_float(&owner, loan, cx);
                assert!(ws.lent_pane_presenter(TARGET).is_none());
                assert_eq!(ws.tab_window_to_restore(None), Some(tab));
            });
        },
    );
}

#[::core::prelude::v1::test]
fn pane_window_close_addresses_an_undoable_pane_not_its_tab() {
    with_presenter_test("pane_window_close_addresses_an_undoable_pane_not_its_tab", |owner, cx| {
        let (rt, mut peer, presenter) = setup_scoped_commands(owner, cx, "pane.close", true, true);
        let mut messages = owner.update(cx, |ws, _, _| start_ordered_worker(ws, &rt)).unwrap();
        press(presenter, cx, &binding_press());
        let submit = rt.block_on(async {
            let preflight = next_routing_request(&mut peer).await;
            assert_eq!(preflight["method"], "session.attach");
            answer_request(&mut peer, &preflight, json!({"view":commands_view(true)})).await;
            tokio::time::timeout(std::time::Duration::from_secs(3), messages.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(submit, Msg::SubmitSurface(_)));
        owner.update(cx, |ws, _, cx| ws.on_msg(submit, cx)).unwrap();
        rt.block_on(async {
            let call = next_routing_request(&mut peer).await;
            assert_eq!(call["method"], "block.close");
            assert_eq!(call["payload"], json!({"session_id":"fixture", "block_id":TARGET, "undoable_for_secs":60}));
            answer_request(&mut peer, &call, json!({})).await;
            no_input(&mut peer).await;
        });
    });
}

fn disallowed_shortcuts(name: &str, loan: bool) {
    use crate::keybind::{Keymap, command};
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) = setup_scoped_commands(owner, cx, "pane.zoom", loan, loan);
        // Rebind every registered shortcut individually, including commands with no default key.
        for mut shortcut in crate::settings::default_shortcuts() {
            let Some(cmd) = command(&shortcut.id) else { continue };
            if matches!(
                cmd,
                Command::Paste
                    | Command::Copy
                    | Command::CopyPaneId
                    | Command::SelectAll
                    | Command::Find
                    | Command::FindNext(_)
                    | Command::ScrollPage(_)
                    | Command::ScrollEdge(_)
                    | Command::PromptJump(_)
                    | Command::ClearTerminal
                    | Command::ResetTerminal
                    | Command::RenamePane
                    | Command::ClosePane
                    | Command::SplitRight
                    | Command::SplitDown
                    | Command::Focus(_)
                    | Command::FocusNoWrap(_)
                    | Command::FloatPane
                    | Command::MinimizePane
                    | Command::RestoreTabWindow(_)
            ) || (!loan && matches!(cmd, Command::Zoom | Command::CloseCurrentTab | Command::CloseSession))
            {
                continue;
            }
            shortcut.custom_keys = Some(vec!["alt+f6".into()]);
            owner
                .update(cx, |ws, _, _| {
                    ws.server_keymap = None;
                    ws.keys = Keymap::new(std::slice::from_ref(&shortcut));
                })
                .unwrap();
            press(presenter, cx, &binding_press());
            let unexpected = rt.block_on(async {
                tokio::time::timeout(std::time::Duration::from_millis(12), next_routing_request(&mut peer)).await
            });
            assert!(unexpected.is_err(), "{} sent {unexpected:?}", shortcut.id);
            assert_eq!(cx.windows().len(), 2, "{} opened a window", shortcut.id);
        }
        owner
            .update(cx, |ws, _, _| {
                ws.take_keymap(&json!({
                    "bindings":[{"keys":["alt+f6","x"],"action":"fixture_script"}],
                    "actions":[{"name":"fixture_script","kind":"lua"}],
                }))
            })
            .unwrap();
        press(presenter, cx, &binding_press());
        press(presenter, cx, &KeyDownEvent { keystroke: Keystroke::parse("x").unwrap(), ..binding_press() });
        rt.block_on(no_input(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn cancelling_optional_close_releases_presenter_guard() {
    with_presenter_test("cancelling_optional_close_releases_presenter_guard", |owner, cx| {
        let (rt, mut peer, _presenter) = setup_commands(owner, cx, "client.tab.close", false);
        owner
            .update(cx, |ws, _, cx| {
                ws.settings.close_policy = crate::settings::ClosePolicy::Always;
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                ws.msg_tx = tx;
                let connection = ws.accepted_epoch();
                assert!(ws.queue_presented_tab_close("fixture", "presented", connection));
                assert!(ws.presenter_closes.tab_pending(ws.endpoint(), "fixture", "presented"));
                let Msg::ClosePolicyPrompt(closes) = rx.try_recv().unwrap() else { panic!("expected confirmation") };
                for close in closes {
                    close.cancelled(ws, cx);
                }
                assert!(!ws.presenter_closes.tab_pending(ws.endpoint(), "fixture", "presented"));
            })
            .unwrap();
        rt.block_on(no_input(&mut peer));
    });
}
