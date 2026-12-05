use super::*;
use crate::workspace::tests::with_test_workspace_using;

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
    let target = json!({"block_id": TARGET, "flavor":"com.superlogical.terminal.shell"});
    let sibling = json!({"block_id": ALT, "flavor":"com.superlogical.terminal.shell"});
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
    owner
        .update(cx, |ws, _, cx| {
            let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
            show_test_snapshot(ws, commands_view(floating));
            for block in [TARGET, "peer-pane"] {
                install_text(ws, block);
            }
            ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":action}]}));
            if matches!(action, "pane.clear_terminal" | "pane.reset_terminal") {
                ws.settings.shortcuts.iter_mut().find(|entry| entry.id == action).unwrap().custom_keys =
                    Some(vec!["alt+f6".into()]);
            }
            let _ = start_ordered_worker(ws, &rt);
            let presenter = present(ws, "presented", cx);
            let token = ws.presented_tab("presented").unwrap();
            ws.with_surface(SurfaceKey::Presenter(token), |ws| {
                ws.surface.stage_area = Bounds::new(point(px(0.), px(0.)), size(px(640.), px(480.)));
            });
            (rt, peer, presenter)
        })
        .unwrap()
}

fn press(presenter: WindowHandle<PresenterWindow>, cx: &mut App, key: &KeyDownEvent) {
    presenter
        .update(cx, |this, window, cx| {
            this.focus.focus(window, cx);
            assert!(this.shortcut(key, window, cx), "fixture key must be recognized");
        })
        .unwrap();
}

fn rpc_test(
    name: &str,
    action: &'static str,
    method: &'static str,
    field: &'static str,
    id: &'static str,
    floating: bool,
    extra: Value,
) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) = setup_commands(owner, cx, action, floating);
        let mut messages = (method == "session.new_split").then(|| {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            owner.update(cx, |ws, _, _| ws.msg_tx = tx).unwrap();
            rx
        });
        press(presenter, cx, &binding_press());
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

addressed!(split_right, "pane.split.right", "session.new_split", "anchor_id", TARGET, false, {"direction":"horizontal"});
addressed!(split_down, "pane.split.down", "session.new_split", "anchor_id", TARGET, false, {"direction":"vertical"});
addressed!(float_pane, "pane.float", "session.float_block", "block_id", TARGET, false, {});
addressed!(dock_pane, "pane.float", "session.move_block", "block_id", TARGET, true, {"anchor_block_id": ALT});
addressed!(minimize_pane, "pane.minimize_floating", "session.set_layer_state", "layer_id", "presented-float", true, {"state":"minimized"});
addressed!(clear_terminal, "pane.clear_terminal", "block.method", "block_id", TARGET, false, {"method":"clear"});
addressed!(reset_terminal, "pane.reset_terminal", "block.method", "block_id", TARGET, false, {"method":"reset"});

#[::core::prelude::v1::test]
fn direction_waits_for_reply_and_admitted_focus() {
    with_presenter_test("direction_waits_for_reply_and_admitted_focus", |owner, cx| {
        let (rt, mut peer, presenter) = setup_commands(owner, cx, "pane.focus.right", false);
        press(presenter, cx, &binding_press());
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
        owner
            .update(cx, |ws, _, _| {
                let mut next = commands_view(false);
                next["windows"][1]["focused_block_id"] = json!(ALT);
                next["revision"] = json!(2);
                show_test_snapshot(ws, next);
            })
            .unwrap();
        press(presenter, cx, &binding_press());
        let next = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(next["method"], "session.focus_block");
        assert_eq!(next["payload"]["block_id"], TARGET);
    });
}

#[::core::prelude::v1::test]
fn paste_names_the_presenters_block() {
    with_test_clipboard_workspace(module_path!(), "paste_names_the_presenters_block", |owner, app| {
        let (rt, mut peer) = app.update(|cx| {
            let (rt, peer, presenter) = setup_commands(owner, cx, "pane.paste", false);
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
fn copy_reads_only_the_presenters_selection() {
    with_test_clipboard_workspace(module_path!(), "copy_reads_only_the_presenters_selection", |owner, app| {
        let (rt, mut peer) = app.update(|cx| {
            let (rt, peer, presenter) = setup_commands(owner, cx, "pane.copy", false);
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
            assert_eq!(close["payload"]["undoable"], true);
            assert_eq!(
                close["payload"][if pane { "block_id" } else { "window_id" }],
                if pane { TARGET } else { "presented" }
            );
            answer_request(&mut peer, &close, json!({})).await;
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
                ws.queue_tab_window_pane_close(epoch, TARGET);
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
                ws.queue_tab_window_pane_close(epoch, TARGET);
                assert!(jobs.try_recv().is_err(), "a detached pane can reappear without Undo Close");

                for (block, may_close) in [(ALT, false), (TARGET, true)] {
                    let undone = super::super::super::undo_close::undo_result(Ok(
                        json!({"session_id":"fixture", "block_id":block}),
                    ));
                    ws.finish_undo_close(ws.navigation + 1, undone, cx);
                    ws.queue_tab_window_pane_close(epoch, TARGET);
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
                assert!(ws.queue_close(UndoableClose::other(keep, "fixture", "presented", ws.accepted_epoch())));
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
    with_presenter_test("rename_submits_only_the_presenters_address", |owner, cx| {
        let (rt, mut peer, presenter) = setup_commands(owner, cx, "pane.rename", false);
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

fn local_test(name: &str, action: &'static str, verify: impl FnOnce(&mut Workspace) + 'static) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) = setup_commands(owner, cx, action, false);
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
fn restore_shortcut_closes_only_its_tab_window() {
    with_presenter_test("restore_shortcut_closes_only_its_tab_window", |owner, cx| {
        let (_rt, _peer, presenter) = setup_commands(owner, cx, crate::commands::RESTORE_TAB_WINDOW_ACTION, false);
        press(presenter, cx, &binding_press());
        assert!(presenter.read(cx).is_err());
        assert!(owner.read(cx).unwrap().presented_tab("presented").is_none());
    });
}

#[::core::prelude::v1::test]
fn disallowed_shortcuts_and_lua_sequences_send_nothing() {
    use crate::keybind::{Keymap, command};
    with_presenter_test("disallowed_shortcuts_and_lua_sequences_send_nothing", |owner, cx| {
        let (rt, mut peer, presenter) = setup_commands(owner, cx, "pane.zoom", false);
        // Rebind every registered shortcut individually, including commands with no default key.
        for mut shortcut in crate::settings::default_shortcuts() {
            let Some(cmd) = command(&shortcut.id) else { continue };
            if matches!(
                cmd,
                Command::Paste
                    | Command::Copy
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
                    | Command::Zoom
                    | Command::FloatPane
                    | Command::MinimizePane
                    | Command::Focus(_)
                    | Command::FocusNoWrap(_)
                    | Command::CloseCurrentTab
                    | Command::CloseSession
                    | Command::RestoreTabWindow(_)
            ) {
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
