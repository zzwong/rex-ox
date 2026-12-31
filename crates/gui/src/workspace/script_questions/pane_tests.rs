use super::*;
use crate::workspace::tests::{bootstrap_test_terminal_peer_with_revision, show_test_snapshot, with_test_workspace_at};
use serde_json::json;

fn view() -> Value {
    json!({"session_id":"fixture", "revision":2, "active_window_id":"one", "windows":[
        {"window_id":"one", "focused_block_id":"b1", "layers":[{"kind":"tiled", "layout":{"block_id":"b1"},
            "blocks":[{"block_id":"b1", "label":"Files"}]}]},
        {"window_id":"two", "label":"Lab Beta", "focused_block_id":"b2", "layers":[{"kind":"tiled",
            "layout":{"block_id":"b2"}, "blocks":[{"block_id":"b2", "label":"Notes"}]}]}
    ]})
}

fn ask(ws: &mut Workspace, session: &str, block: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    let request = json!({"call_id":"question", "prompt":{"kind":"input", "title":"Rename"},
        "session_id":session, "block_id":block});
    ws.prompt_requested(ws.accepted_epoch(), &request, Instant::now(), window, cx);
    ws.settle_prompts(window, cx);
}

#[::core::prelude::v1::test]
fn the_last_window_drawn_does_not_own_another_windows_field() {
    use crate::{
        palette::{Action, Mode},
        rename::Target,
    };
    use gpui_kit::{AppContext, component::input::InputEvent};
    crate::workspace::tests::with_test_clipboard_workspace_at(
        module_path!(),
        "the_last_window_drawn_does_not_own_another_windows_field",
        "/lab/question.sock",
        |owner, app| {
            tests::allow_local_questions();
            let (_rt, _peer, presenter) = app.update(|cx| {
                owner
                    .update(cx, |ws, _, cx| {
                        let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                        show_test_snapshot(ws, view());
                        (rt, peer, ws.open_test_presenter("two", cx))
                    })
                    .unwrap()
            });
            for target in [
                Some(Target::Tab("one".into())),
                Some(Target::Pane("b1".into())),
                Some(Target::Session("fixture".into())),
                None,
            ] {
                let field = app.update(|cx| {
                    owner
                        .update(cx, |ws, window, cx| {
                            if let Some(target) = &target {
                                ws.open_palette(Mode::Rename(target.clone()), window, cx);
                            } else {
                                ask(ws, "fixture", "b1", window, cx);
                                if ws.has_waiting_question() {
                                    ws.open_waiting_question(window, cx);
                                }
                            }
                            ws.palette.as_ref().unwrap().input.clone()
                        })
                        .unwrap()
                });
                app.update(|cx| {
                    cx.update_window(owner.into(), |_, window, cx| {
                        window.draw(cx).clear(cx);
                        field.update(cx, |input, cx| input.set_value("changed", window, cx));
                    })
                    .unwrap();
                });
                app.update(|cx| {
                    cx.update_window(presenter, |_, window, cx| {
                        window.activate_window();
                        window.draw(cx).clear(cx);
                    })
                    .unwrap()
                });
                app.update(|cx| {
                    cx.update_window(owner.into(), |_, window, cx| {
                        window.activate_window();
                        field.update(cx, |input, cx| {
                            input.set_value("changedz", window, cx);
                            cx.emit(InputEvent::Change);
                        });
                    })
                    .unwrap()
                });
                app.update(|cx| {
                    owner
                        .update(cx, |ws, window, cx| {
                            let p = ws.palette.as_ref().unwrap();
                            let value = p.query(cx);
                            assert_eq!(value, "changedz");
                            let expected = match target {
                                Some(target) => Action::Rename(target, value),
                                None => Action::Answer(Answer::Text(value)),
                            };
                            assert_eq!(p.chosen(), Some(expected));
                            ws.dismiss_palette(window, cx);
                        })
                        .unwrap()
                });
            }
        },
    );
}

#[::core::prelude::v1::test]
fn workspace_fields_still_receive_changes_and_enter_after_a_presenter_paints() {
    use gpui_kit::{AppContext, Focusable, Keystroke};
    crate::workspace::tests::with_test_clipboard_workspace_at(
        module_path!(),
        "workspace_fields_still_receive_changes_and_enter_after_a_presenter_paints",
        "/lab/question.sock",
        |owner, app| {
            let (_rt, _peer, presenter) = app.update(|cx| {
                owner
                    .update(cx, |ws, _, cx| {
                        let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                        show_test_snapshot(ws, view());
                        crate::workspace::tests::install_test_mirror(ws, "b1", rex_core::pane::Pane::new(1).unwrap());
                        (rt, peer, ws.open_test_presenter("two", cx))
                    })
                    .unwrap()
            });
            let edit = |app: &mut gpui_kit::TestApp, key: &'static str| {
                app.update(|cx| {
                    cx.update_window(owner.into(), |_, w, cx| w.draw(cx).clear(cx)).unwrap();
                    cx.update_window(presenter, |_, w, cx| w.draw(cx).clear(cx)).unwrap();
                });
                app.update(|cx| {
                    cx.update_window(owner.into(), |_, w, cx| {
                        w.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
                    })
                    .unwrap()
                });
            };
            app.update(|cx| owner.update(cx, |ws, w, cx| ws.open_find(w, cx)).unwrap());
            edit(app, "z");
            app.update(|cx| {
                owner
                    .update(cx, |ws, w, cx| {
                        assert_eq!(ws.active_find().unwrap().needle, "z");
                        ws.close_find(w, cx);
                        ws.start_rename(crate::rename::Target::Tab("one".into()), w, cx);
                    })
                    .unwrap()
            });
            edit(app, "enter");
            app.update(|cx| {
                owner
                    .update(cx, |ws, w, cx| {
                        assert!(ws.rename.is_none());
                        ws.toggle_activity(w, cx);
                        ws.activity_panel.as_mut().unwrap().selected = 42;
                    })
                    .unwrap()
            });
            edit(app, "z");
            app.update(|cx| {
                owner
                    .update(cx, |ws, w, cx| {
                        assert_ne!(ws.activity_panel.as_ref().unwrap().selected, 42);
                        ws.close_activity(w, cx);
                        ws.open_switcher(w, cx);
                    })
                    .unwrap()
            });
            edit(app, "z");
            edit(app, "enter");
            app.update(|cx| {
                owner
                    .update(cx, |ws, w, cx| {
                        assert!(!ws.switcher_is_open());
                        ws.show_test_ssh_ask(w, cx);
                    })
                    .unwrap()
            });
            edit(app, "enter");
            app.update(|cx| {
                owner
                    .update(cx, |ws, w, cx| {
                        assert!(ws.ssh_ask.is_none());
                        ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
                        ws.sidebar_open = true;
                        ws.sidebar_filter.read(cx).focus_handle(cx).focus(w, cx);
                    })
                    .unwrap()
            });
            edit(app, "z");
            app.update(|cx| assert_eq!(owner.read(cx).unwrap().sidebar_state.filter_query(), "z"));
        },
    );
}

#[::core::prelude::v1::test]
fn a_pane_question_uses_the_tab_window_and_cancels_on_restore() {
    use gpui_kit::{AppContext, Focusable};
    with_test_workspace_at(
        module_path!(),
        "a_pane_question_uses_the_tab_window_and_cancels_on_restore",
        "/lab/question.sock",
        |owner, cx| {
            tests::allow_local_questions();
            let (rt, mut peer, presenter, token) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                    show_test_snapshot(ws, view());
                    let presenter = ws.open_test_presenter("two", cx);
                    let token = ws.presented_tab("two").unwrap();
                    ws.with_surface(SurfaceKey::Presenter(token), |ws| ws.surface.window_active = true);
                    ask(ws, "fixture", "b2", window, cx);
                    assert!(!ws.has_waiting_question());
                    assert!(!ws.has_script_question_card());
                    (rt, peer, presenter, token)
                })
                .unwrap();
            let key = SurfaceKey::Presenter(token);
            cx.update_window(presenter, |_, window, cx| {
                window.draw(cx).clear(cx);
                let ws = owner.read(cx).unwrap();
                assert!(ws.question_on(key));
                let card = ws.surface_for(key).unwrap().question_card.as_ref().unwrap();
                assert!(card.input.read(cx).focus_handle(cx).is_focused(window));
                assert_eq!(card.prompt.as_ref().unwrap().prompt.pane.as_ref().unwrap().block, "b2");
            })
            .unwrap();
            owner
                .update(cx, |ws, _, cx| {
                    ws.restore_presenter(token, cx);
                    assert!(ws.script_questions.queue.is_empty());
                })
                .unwrap();
            rt.block_on(tests::receive_question_reply(&mut peer, &Answer::Cancelled));
        },
    );
}

#[::core::prelude::v1::test]
fn presenter_question_blocks_scroll_bottom_before_and_after_paint() {
    use gpui_kit::AppContext;

    with_test_workspace_at(
        module_path!(),
        "presenter_question_blocks_scroll_bottom_before_and_after_paint",
        "/lab/question.sock",
        |owner, cx| {
            tests::allow_local_questions();
            let (_rt, _peer, presenter, key) = owner
                .update(cx, |ws, _, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                    let mut snapshot = view();
                    let block = &mut snapshot["windows"][1]["layers"][0]["blocks"][0];
                    block["flavor"] = json!(rex_core::session::SHELL_FLAVOR);
                    block["ui"] = json!(["terminal"]);
                    show_test_snapshot(ws, snapshot);
                    let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options {
                        cols: 48,
                        rows: 4,
                        max_scrollback: 1 << 16,
                    })
                    .unwrap();
                    terminal.vt_write(&b"History\r\n".repeat(100));
                    ws.terminals.install_fixture("b2", rex_core::pane::Pane::for_terminal(terminal).unwrap());
                    let mut term = ws.terminals.present("b2").unwrap();
                    term.scroll_edge(true);
                    term.refresh();
                    let presenter = ws.open_test_presenter("two", cx);
                    (rt, peer, presenter, SurfaceKey::Presenter(ws.presented_tab("two").unwrap()))
                })
                .unwrap();
            cx.update_window(presenter, |_, window, cx| {
                window.draw(cx).clear(cx);
                owner
                    .update(cx, |ws, main, cx| {
                        ws.with_surface(key, |ws| ws.surface.window_active = true);
                        ask(ws, "fixture", "b2", main, cx);
                        ws.with_surface(key, |ws| {
                            let bounds = ws.surface.painted_scroll_buttons["b2"];
                            ws.with_question_palette(cx, |ws, cx| ws.settle_surface_question(false, window, cx));
                            assert!(ws.surface.question_card.is_some());
                            // The previous frame's AccessKit click can arrive without a mouse hit test.
                            ws.activate_scroll_button("b2", bounds, window, cx);
                            assert!(ws.terminals.get("b2").unwrap().pane.scrolled().is_some());
                        })
                        .unwrap();
                    })
                    .unwrap();
                window.draw(cx).clear(cx);
                let surface = owner.read(cx).unwrap().surface_for(key).unwrap();
                assert!(surface.question_card.is_some());
                assert!(surface.painted_scroll_buttons.is_empty());
            })
            .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_tab_window_protects_its_pane_but_not_the_next_question() {
    use gpui_kit::{AppContext, Keystroke};
    crate::workspace::tests::with_test_clipboard_workspace_at(
        module_path!(),
        "a_tab_window_protects_its_pane_but_not_the_next_question",
        "/lab/question.sock",
        |owner, app| {
            tests::allow_local_questions();
            let (_rt, _peer, presenter, key) = app.update(|cx| {
                owner
                    .update(cx, |ws, _, cx| {
                        let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                        show_test_snapshot(ws, view());
                        let presenter = ws.open_test_presenter("two", cx);
                        (rt, peer, presenter, SurfaceKey::Presenter(ws.presented_tab("two").unwrap()))
                    })
                    .unwrap()
            });
            app.update(|cx| cx.update_window(presenter, |_, window, _| window.activate_window()).unwrap());
            app.run_until_parked();
            let type_key = |app: &mut gpui_kit::TestApp, text| {
                app.update(|cx| {
                    cx.update_window(presenter, |_, window, cx| {
                        window.draw(cx).clear(cx);
                        window.dispatch_keystroke(Keystroke::parse(text).unwrap(), cx);
                    })
                    .unwrap();
                })
            };
            for text in ["d", "z"] {
                app.update(|cx| owner.update(cx, |ws, window, cx| ask(ws, "fixture", "b2", window, cx)).unwrap());
                type_key(app, text);
                app.update(|cx| {
                    owner
                        .update(cx, |ws, _, cx| {
                            let card = ws.surface_for(key).unwrap().question_card.as_ref().unwrap();
                            assert_eq!(card.query(cx), text);
                            ws.prompt_ended(ws.accepted_epoch(), &json!({"call_id":"question"}), cx);
                        })
                        .unwrap()
                });
                type_key(app, "q");
                app.update(|cx| {
                    let ws = owner.read(cx).unwrap();
                    assert_eq!(ws.surface_for(key).unwrap().pane_window_notice, Some(ENDED));
                    assert!(ws.surface.question_pause.is_none());
                });
            }
        },
    );
}

#[::core::prelude::v1::test]
fn a_presenter_waits_for_typing_and_leaves_the_main_editor_alone() {
    use gpui_kit::{AppContext, Focusable};
    with_test_workspace_at(
        module_path!(),
        "a_presenter_waits_for_typing_and_leaves_the_main_editor_alone",
        "/lab/question.sock",
        |owner, cx| {
            tests::allow_local_questions();
            let (_rt, _peer, presenter, key, main) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                    show_test_snapshot(ws, view());
                    let presenter = ws.open_test_presenter("two", cx);
                    let key = SurfaceKey::Presenter(ws.presented_tab("two").unwrap());
                    ws.open_palette(crate::palette::Mode::Commands, window, cx);
                    let main = ws.palette.as_ref().unwrap().input.clone();
                    ask(ws, "fixture", "b2", window, cx);
                    (rt, peer, presenter, key, main)
                })
                .unwrap();
            let root = owner.root(cx).unwrap();
            cx.update_window(presenter, |_, window, cx| {
                root.update(cx, |ws, cx| {
                    ws.with_surface_in(key, window, |ws, window| {
                        ws.with_question_palette(cx, |ws, cx| {
                            ws.settle_surface_question(true, window, cx);
                            ws.settle_surface_question(false, window, cx);
                            assert!(ws.has_waiting_question());
                            assert!(ws.surface.focus.is_focused(window));
                            assert!(ws.open_waiting_question(window, cx));
                        });
                    });
                });
                window.draw(cx).clear(cx);
                window.dispatch_keystroke(gpui_kit::Keystroke::parse("x").unwrap(), cx);
            })
            .unwrap();
            owner
                .update(cx, |ws, window, cx| {
                    let card = ws.surface_for(key).unwrap().question_card.as_ref().unwrap();
                    assert_eq!(card.input.read(cx).value().as_ref(), "x");
                    assert_eq!(ws.palette.as_ref().unwrap().input, main);
                    assert!(main.read(cx).value().is_empty());
                    assert!(main.read(cx).focus_handle(cx).is_focused(window));
                    ws.prompt_ended(ws.accepted_epoch(), &json!({"call_id":"question"}), cx);
                })
                .unwrap();
            cx.update_window(presenter, |_, window, cx| {
                window.draw(cx).clear(cx);
                let surface = owner.read(cx).unwrap().surface_for(key).unwrap();
                assert!(surface.question_card.is_none());
                assert!(surface.focus.is_focused(window));
            })
            .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_waiting_and_open_question_tracks_its_original_block() {
    with_test_workspace_at(
        module_path!(),
        "a_waiting_and_open_question_tracks_its_original_block",
        "/lab/question.sock",
        |owner, cx| {
            tests::allow_local_questions();
            owner
                .update(cx, |ws, window, cx| {
                    let (_rt, _, _peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                    let mut layout = view();
                    layout["windows"][1]["label"] = Value::Null;
                    show_test_snapshot(ws, layout.clone());
                    ask(ws, "fixture", "b2", window, cx);
                    assert_eq!(ws.waiting_question_label(|_| true).unwrap(), "Question from Tab 2 · “Notes”");
                    layout["revision"] = json!(3);
                    layout["windows"].as_array_mut().unwrap().reverse();
                    show_test_snapshot(ws, layout.clone());
                    assert_eq!(ws.waiting_question_label(|_| true).unwrap(), "Question from Tab 1 · “Notes”");
                    assert!(ws.open_waiting_question(window, cx));
                    layout["revision"] = json!(4);
                    layout["windows"][0]["label"] = json!("Drafts");
                    show_test_snapshot(ws, layout);
                    ws.settle_prompts(window, cx);
                    let card = ws.palette.as_ref().unwrap();
                    assert!(card.section_in(ws, |_| true).unwrap().ends_with("“Drafts” · “Notes”"));
                    assert!(card.section_in(ws, |_| false).unwrap().starts_with("1 · "));
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_visible_sibling_cannot_take_the_keyboard() {
    with_test_workspace_at(
        module_path!(),
        "a_visible_sibling_cannot_take_the_keyboard",
        "/lab/question.sock",
        |owner, cx| {
            tests::allow_local_questions();
            owner
                .update(cx, |ws, window, cx| {
                    let (_rt, _, _peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                    let mut layout = view();
                    let layer = &mut layout["windows"][0]["layers"][0];
                    layer["layout"] = json!({"split":{
                        "direction":"horizontal", "before":{"block_id":"b1"}, "after":{"block_id":"b3"}
                    }});
                    layer["blocks"].as_array_mut().unwrap().push(json!({"block_id":"b3", "label":"Files"}));
                    show_test_snapshot(ws, layout);
                    ws.surface.window_active = true;
                    ws.surface.focus.focus(window, cx);
                    ask(ws, "fixture", "b3", window, cx);
                    assert!(!ws.has_script_question_card());
                    assert_eq!(
                        ws.waiting_question_label(|_| true).as_deref(),
                        Some("Question from Tab 1 · Right · “Files”")
                    );
                    assert_eq!(ws.waiting_question_label(|_| false).as_deref(), Some("? 1.2"));
                    assert!(!ws.highlight_asking_pane("b3"));
                    assert!(ws.open_waiting_question(window, cx));
                    assert!(ws.highlight_asking_pane("b3"));
                    assert!(!ws.highlight_asking_pane("b1"));
                    ws.dismiss_palette(window, cx);
                    assert!(!ws.highlight_asking_pane("b3"));
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_waiting_shortcut_returns_to_the_open_tab_card() {
    use gpui_kit::AppContext;
    crate::workspace::tests::with_test_clipboard_workspace_at(
        module_path!(),
        "a_waiting_shortcut_returns_to_the_open_tab_card",
        "/lab/question.sock",
        |owner, app| {
            tests::allow_local_questions();
            let (_rt, _peer, presenter) = app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                        show_test_snapshot(ws, view());
                        let presenter = ws.open_test_presenter("two", cx);
                        let token = ws.presented_tab("two").unwrap();
                        ws.with_surface(SurfaceKey::Presenter(token), |ws| ws.surface.window_active = true);
                        ask(ws, "fixture", "b2", window, cx);
                        (rt, peer, presenter)
                    })
                    .unwrap()
            });
            app.update(|cx| cx.update_window(presenter, |_, window, cx| window.draw(cx).clear(cx)).unwrap());
            app.update(|cx| owner.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        let request = json!({"call_id":"second", "prompt":{"kind":"input"}});
                        ws.prompt_requested(ws.accepted_epoch(), &request, Instant::now(), window, cx);
                        assert!(ws.has_waiting_question());
                        assert!(ws.open_waiting_question(window, cx));
                        assert!(ws.palette.is_none());
                        assert_eq!(ws.script_questions.queue.shown.as_ref().unwrap().call.id, "question");
                        assert_eq!(ws.script_questions.queue.waiting.front().unwrap().call.id, "second");
                    })
                    .unwrap()
            });
            app.update(|cx| assert_eq!(cx.active_window(), Some(presenter)));
        },
    );
}

#[::core::prelude::v1::test]
fn a_float_asks_inline_unless_hidden_or_from_another_session() {
    with_test_workspace_at(
        module_path!(),
        "a_float_asks_inline_unless_hidden_or_from_another_session",
        "/lab/question.sock",
        |owner, cx| {
            tests::allow_local_questions();
            owner
                .update(cx, |ws, window, cx| {
                    let (_rt, _, _peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                    let mut view = view();
                    let layer = json!({"kind":"floating", "layer_id":"notes", "layout":{"block_id":"b3"},
                        "blocks":[{"block_id":"b3", "label":"Notes"}]});
                    view["windows"][0]["layers"].as_array_mut().unwrap().push(layer);
                    view["windows"][0]["focused_block_id"] = json!("b3");
                    ws.surface.window_active = true;
                    ws.surface.focus.focus(window, cx);
                    show_test_snapshot(ws, view.clone());
                    ask(ws, "fixture", "b3", window, cx);
                    assert!(ws.has_script_question_card());
                    ws.dismiss_palette(window, cx);
                    ask(ws, "other", "b3", window, cx);
                    assert!(ws.waiting_question_label(|_| true).unwrap().ends_with("Pane b3"));
                    ws.prompt_ended(ws.accepted_epoch(), &json!({"call_id":"question"}), cx);
                    view["revision"] = json!(3);
                    view["windows"][0]["layers"][1]["state"] = json!("minimized");
                    show_test_snapshot(ws, view);
                    ask(ws, "fixture", "b3", window, cx);
                    assert!(ws.has_waiting_question());
                    assert!(!ws.has_script_question_card());
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn an_announced_view_does_not_open_a_question_on_the_departing_tab() {
    with_test_workspace_at(
        module_path!(),
        "an_announced_view_does_not_open_a_question_on_the_departing_tab",
        "/lab/question.sock",
        |owner, cx| {
            tests::allow_local_questions();
            owner
                .update(cx, |ws, window, cx| {
                    let (_rt, _, _peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                    show_test_snapshot(ws, view());
                    ws.displayed.announce("fixture", 3);
                    ask(ws, "fixture", "b1", window, cx);
                    assert_eq!(ws.waiting_question_label(|_| true).as_deref(), Some("Question from Pane b1"));
                    let mut next = view();
                    next["revision"] = json!(3);
                    next["active_window_id"] = json!("two");
                    show_test_snapshot(ws, next);
                    ws.settle_prompts(window, cx);
                    assert!(ws.has_waiting_question());
                    assert!(!ws.has_script_question_card());
                    assert_eq!(ws.main_tab_id(), Some("two"));
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_background_pane_waits_without_changing_tabs_only_from_r74() {
    with_test_workspace_at(
        module_path!(),
        "a_background_pane_waits_without_changing_tabs_only_from_r74",
        "/lab/question.sock",
        |owner, cx| {
            tests::allow_local_questions();
            owner
                .update(cx, |ws, window, cx| {
                    for revision in [73, 74] {
                        let (_rt, _, _peer) = bootstrap_test_terminal_peer_with_revision(ws, revision);
                        show_test_snapshot(ws, view());
                        ask(ws, "fixture", "b2", window, cx);
                        assert_eq!(ws.main_tab_id(), Some("one"));
                        assert_eq!(ws.has_script_question_card(), revision == 73);
                        if revision == 74 {
                            assert_eq!(
                                ws.waiting_question_label(|_| true).unwrap(),
                                "Question from Tab 2 · “Lab Beta” · “Notes”"
                            );
                            assert!(ws.open_waiting_question(window, cx));
                        }
                        ws.dismiss_palette(window, cx);
                    }
                })
                .unwrap();
        },
    );
}
