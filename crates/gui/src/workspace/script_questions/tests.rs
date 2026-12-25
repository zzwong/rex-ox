use gpui_kit::{App, AppContext, Focusable};
use serde_json::json;

use super::*;
use crate::workspace::tests::{
    TestPeer, test_workspace_root_at, with_test_clipboard_workspace_at, with_test_workspace, with_test_workspace_at,
};

#[::core::prelude::v1::test]
fn reply_prepared_before_reconnect_is_not_written_on_the_new_socket() {
    use futures::StreamExt;
    use rex_core::control::Event;

    use crate::workspace::tests::{accept_test_peer, connect_test_peer};

    with_test_workspace(
        module_path!(),
        "reply_prepared_before_reconnect_is_not_written_on_the_new_socket",
        |workspace, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
            let (ctl, mut events, peer) = rt.block_on(connect_test_peer(&listener));
            workspace
                .update(cx, |ws, _, _| {
                    crate::workspace::tests::mark_test_attached(ws);
                    crate::workspace::tests::bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                    ws.rt = rt.handle().clone();
                    let call = Call { source: ws.question_source().unwrap(), id: "old-call".into(), deadline: None };

                    drop(peer);
                    let mut current = rt.block_on(async {
                        let next = accept_test_peer(&listener, true).await;
                        let connection = tokio::time::timeout(Duration::from_secs(2), async {
                            loop {
                                if let Event::Back { connection, .. } = events.recv().await.unwrap() {
                                    break connection;
                                }
                            }
                        })
                        .await
                        .unwrap();
                        assert_ne!(connection, call.source.connection);
                        next
                    });
                    // The socket has recovered, but the workspace has not processed Back yet.
                    let payload = prompt::reply(&call.id, &Answer::Cancelled);
                    ws.send_question_reply(call, payload);
                    ctl.send("fixture.after", Value::Null);
                    let request = rt
                        .block_on(async { tokio::time::timeout(Duration::from_secs(2), current.next()).await })
                        .unwrap()
                        .unwrap()
                        .unwrap()
                        .into_text()
                        .unwrap();
                    let request: Value = serde_json::from_str(&request).unwrap();
                    assert_eq!(request["method"], "fixture.after", "the old reply must never reach the new peer");
                })
                .unwrap();
        },
    );
}

type UnixPeer = tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>;

fn unix_fixture(
    rt: &tokio::runtime::Runtime,
    listener: &tokio::net::UnixListener,
) -> (rex_core::control::Control, UnixPeer) {
    use crate::workspace::tests::accept_test_stream;
    use rex_core::control::Control;

    let socket = listener.local_addr().unwrap();
    let address = socket.as_pathname().unwrap().to_str().unwrap();
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (control, peer) = tokio::join!(Control::connect(address), async {
                accept_test_stream(listener.accept().await.unwrap().0, false).await
            });
            (control.unwrap().0, peer)
        })
        .await
        .expect("Unix control handshake")
    })
}

fn expect_reply(rt: &tokio::runtime::Runtime, peer: &mut UnixPeer, payload: Value) {
    use futures::StreamExt;

    let request = rt.block_on(async {
        let text = tokio::time::timeout(Duration::from_secs(2), peer.next())
            .await
            .expect("no reply reached the fixture")
            .unwrap()
            .unwrap()
            .into_text()
            .unwrap();
        serde_json::from_str::<Value>(&text).unwrap()
    });
    assert_eq!(request["method"], "client.reply");
    assert_eq!(request["payload"], payload);
}

fn write_hosts(hosts: Value) -> std::path::PathBuf {
    let path = Settings::settings_path().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, json!({"script_questions_version": 1, "remote_hosts": hosts}).to_string()).unwrap();
    path
}

#[::core::prelude::v1::test]
fn unix_question_surfaces_share_the_sidebar_label_without_sharing_grants() {
    use crate::sidebar_hosts::ordered_hosts;

    with_test_workspace(
        module_path!(),
        "unix_question_surfaces_share_the_sidebar_label_without_sharing_grants",
        |workspace, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            for suffix in ["?marker=private", "#marker"] {
                // Only the deliberate suffix should affect endpoint redaction.
                let dir = crate::test_socket::private_tempdir_in(std::path::Path::new("/var/tmp"));
                let plain = dir.path().join("fixture.sock");
                let socket = dir.path().join(format!("fixture.sock{suffix}"));
                let file = write_hosts(json!([{"id": "plain", "name": plain, "address": plain}]));
                let before = std::fs::read(&file).unwrap();
                let (suffixed, unsuffixed) = {
                    let _guard = rt.enter();
                    let bind = |path| tokio::net::UnixListener::bind(path).unwrap();
                    (bind(&socket), bind(&plain))
                };
                let (ctl, mut first_peer) = unix_fixture(&rt, &suffixed);
                let attach = |ws: &mut Workspace, ctl: rex_core::control::Control| {
                    let connection = ctl.connection();
                    crate::workspace::tests::bootstrap_test_control(ws, ctl, connection);
                };
                let ask = |ws: &mut Workspace, id, window: &mut Window, cx: &mut Context<Workspace>| {
                    let payload = json!({"call_id": id, "prompt": {"kind": "input", "title": "Fixture"}});
                    ws.prompt_requested(ws.accepted_epoch(), &payload, Instant::now(), window, cx);
                };
                let replace = |address: &std::path::Path, cx: &mut App| {
                    workspace
                        .update(cx, |ws, window, cx| {
                            let local = ws.local_server.clone();
                            window.replace_root(cx, |window, cx| {
                                let mut ws = test_workspace_root_at(rt.handle(), address.to_str().unwrap(), window, cx);
                                ws.local_server = local;
                                ws.settings = Settings::load_from_path(&file);
                                ws.started_via_cli_server = true;
                                crate::workspace::tests::mark_test_attached(&mut ws);
                                ws
                            });
                        })
                        .unwrap();
                };
                replace(&socket, cx);
                workspace
                    .update(cx, |ws, window, cx| {
                        attach(ws, ctl);
                        let row = ordered_hosts(&ws.local_server, ws.endpoint(), &ws.settings.remote_hosts)
                            .into_iter()
                            .find(|row| row.is_current)
                            .unwrap();
                        assert_eq!(row.name, format!("{} (2)", plain.display()));
                        ask(ws, "first", window, cx);
                        expect_reply(&rt, &mut first_peer, prompt::decline("first", REFUSED));
                        let notice = ws.question_notices.toast.as_ref().unwrap();
                        assert_eq!(notice.text.as_ref(), format!("Allow questions from {}", row.name));
                        let grant = notice.question_grant.clone().unwrap();
                        assert_eq!(grant.target, GrantTarget::Attachment);
                        ws.grant_script_questions(&grant, cx);
                        assert!(ws.script_questions.queue.is_empty());

                        ws.note_pane_key();
                        ask(ws, "later", window, cx);
                        ws.settle_prompts(window, cx);
                        assert!(!ws.has_script_question_card());
                        assert_eq!(ws.waiting_question_label(|_| true).unwrap(), format!("Question from {}", row.name));
                        assert!(ws.open_waiting_question(window, cx));
                        assert_eq!(
                            ws.palette.as_ref().unwrap().test_section().unwrap().as_ref(),
                            format!("From {}", row.name),
                        );
                        ws.dismiss_palette(window, cx);
                        expect_reply(&rt, &mut first_peer, prompt::reply("later", &Answer::Cancelled));
                    })
                    .unwrap();
                for (id, address, listener) in
                    [("new-attachment", &socket, &suffixed), ("unsuffixed", &plain, &unsuffixed)]
                {
                    let (ctl, mut peer) = unix_fixture(&rt, listener);
                    if address != &socket {
                        replace(address, cx);
                    }
                    workspace
                        .update(cx, |ws, window, cx| {
                            attach(ws, ctl);
                            ask(ws, id, window, cx);
                            expect_reply(&rt, &mut peer, prompt::decline(id, REFUSED));
                            assert!(ws.script_questions.queue.is_empty());
                        })
                        .unwrap();
                }
                assert_eq!(std::fs::read(&file).unwrap(), before);
            }
        },
    );
}

#[::core::prelude::v1::test]
fn a_presenter_does_not_take_a_second_script_question() {
    with_test_workspace_at(
        module_path!(),
        "a_presenter_does_not_take_a_second_script_question",
        "/lab/question.sock",
        |owner, cx| {
            use futures::StreamExt;
            let path = write_hosts(json!([]));
            std::fs::write(
                &path,
                json!({"script_questions_version":1,"local_allow_script_questions":true}).to_string(),
            )
            .unwrap();
            let (rt, mut peer, presenter) = owner
                .update(cx, |ws, _, cx| {
                    use crate::workspace::tests::bootstrap_test_terminal_peer;
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    (rt, peer, ws.open_test_presenter("w1", cx))
                })
                .unwrap();
            presenter.update(cx, |_, window, _| window.activate_window()).unwrap();
            owner
                .update(cx, |ws, window, cx| {
                    let request = json!({"call_id":"question", "prompt":{"kind":"input", "title":"Lab question"}});
                    for _ in 0..2 {
                        ws.prompt_requested(ws.accepted_epoch(), &request, Instant::now(), window, cx);
                    }
                    assert_eq!(ws.script_questions.queue.waiting.len(), 1);
                    assert!(ws.open_waiting_question(window, cx));
                    ws.answer_prompt(&Answer::Cancelled, cx);
                    ws.answer_prompt(&Answer::Cancelled, cx);
                })
                .unwrap();
            let frame = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap()
            });
            let wire: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert_eq!(wire["method"], "client.reply");
            assert_eq!(wire["payload"], prompt::reply("question", &Answer::Cancelled));
            assert!(
                rt.block_on(async { tokio::time::timeout(Duration::from_millis(150), peer.next()).await }).is_err()
            );
        },
    );
}

pub(super) fn allow_local_questions() {
    let path = write_hosts(json!([]));
    std::fs::write(path, json!({"script_questions_version":1,"local_allow_script_questions":true}).to_string())
        .unwrap();
}

fn show_question(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    show_prompt(ws, json!({"kind":"input", "title":"Lab question"}), window, cx);
}

fn show_prompt(ws: &mut Workspace, prompt: Value, window: &mut Window, cx: &mut Context<Workspace>) {
    let request = json!({"call_id":"question", "prompt": prompt});
    ws.prompt_requested(ws.accepted_epoch(), &request, Instant::now(), window, cx);
    assert!(ws.open_waiting_question(window, cx));
}

fn type_keys(owner: gpui_kit::WindowHandle<Workspace>, app: &mut gpui_kit::TestApp, keys: &[&'static str]) {
    app.update(|cx| {
        cx.update_window(owner.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            for key in keys {
                window.dispatch_keystroke(gpui_kit::Keystroke::parse(key).unwrap(), cx);
            }
        })
        .unwrap();
    });
}

async fn receive_answer(peer: &mut TestPeer, text: &str) -> Value {
    receive_question_reply(peer, &Answer::Text(text.into())).await
}

pub(super) async fn receive_question_reply(peer: &mut TestPeer, answer: &Answer) -> Value {
    use futures::StreamExt;
    let frame = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
    let wire: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    assert_eq!(wire["method"], "client.reply");
    assert_eq!(wire["payload"], prompt::reply("question", answer));
    wire["id"].clone()
}

async fn reply_result(peer: &mut TestPeer, id: Value, code: Option<&str>) {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let mut result = json!({"type":"response","id":id,"seq":0,"payload":{}});
    if let Some(code) = code {
        result["error"] = json!({"code":code,"message":"fixture-only detail"});
    }
    peer.send(Message::text(result.to_string())).await.unwrap();
}

fn settle_reply(
    rt: &tokio::runtime::Runtime,
    app: &mut gpui_kit::TestApp,
    owner: gpui_kit::WindowHandle<Workspace>,
    settled: impl Fn(&Workspace) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
        app.run_until_parked();
        if app.update(|cx| settled(owner.read(cx).unwrap())) {
            return;
        }
        assert!(Instant::now() < deadline, "the answer never settled");
    }
}

#[::core::prelude::v1::test]
fn rejected_answer_keeps_the_same_question_editable() {
    with_test_clipboard_workspace_at(
        module_path!(),
        "rejected_answer_keeps_the_same_question_editable",
        "/lab/question.sock",
        |owner, app| {
            use futures::StreamExt;
            allow_local_questions();
            let (rt, mut peer, field) = app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        let (rt, _, peer) = crate::workspace::tests::bootstrap_test_terminal_peer(ws);
                        show_question(ws, window, cx);
                        let field = ws.palette.as_ref().unwrap().input.clone();
                        field.update(cx, |input, cx| input.set_value("invalid", window, cx));
                        ws.answer_prompt(&Answer::Text("invalid".into()), cx);
                        ws.answer_prompt(&Answer::Text("extra".into()), cx);
                        ws.dismiss_palette(window, cx);
                        assert!(ws.has_script_question_card());
                        (rt, peer, field.entity_id())
                    })
                    .unwrap()
            });
            rt.block_on(async {
                let id = receive_answer(&mut peer, "invalid").await;
                assert!(tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err());
                reply_result(&mut peer, id, Some("bad_request")).await;
            });
            settle_reply(&rt, app, owner, |ws| ws.script_question_reply_notice().is_some_and(|(_, danger)| danger));
            app.update(|cx| {
                owner
                    .update(cx, |ws, _, cx| {
                        let p = ws.palette.as_ref().unwrap();
                        assert_eq!(p.input.entity_id(), field);
                        assert_eq!(p.query(cx), "invalid");
                        ws.answer_prompt(&Answer::Text("Lab Beta".into()), cx);
                    })
                    .unwrap()
            });
            rt.block_on(async {
                let id = receive_answer(&mut peer, "Lab Beta").await;
                reply_result(&mut peer, id, None).await;
            });
            settle_reply(&rt, app, owner, |ws| ws.script_questions.queue.shown.is_none());
            app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        ws.settle_prompts(window, cx);
                        assert!(!ws.has_script_question_card());
                    })
                    .unwrap()
            });
        },
    );
}

#[::core::prelude::v1::test]
fn a_delayed_success_keeps_the_submitted_answer_and_selection_visible() {
    with_test_clipboard_workspace_at(
        module_path!(),
        "a_delayed_success_keeps_the_submitted_answer_and_selection_visible",
        "/lab/question.sock",
        |owner, app| {
            use futures::StreamExt;
            allow_local_questions();
            let (rt, mut peer) = app.update(|cx| {
                crate::workspace::bind_keys(cx);
                owner
                    .update(cx, |ws, window, cx| {
                        let (rt, _, peer) = crate::workspace::tests::bootstrap_test_terminal_peer(ws);
                        let prompt = json!({"kind":"pick", "title":"Lab question", "value":"Lab",
                            "items":[{"id":"one","title":"Lab One"}, {"id":"two","title":"Lab Two"}]});
                        show_prompt(ws, prompt, window, cx);
                        (rt, peer)
                    })
                    .unwrap()
            });
            type_keys(owner, app, &["tab"]);
            app.update(|cx| assert_eq!(owner.read(cx).unwrap().palette.as_ref().unwrap().selected, 1));
            type_keys(owner, app, &["shift-tab"]);
            let answer = Answer::Ids(vec!["one".into()]);
            app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        let p = ws.palette.as_ref().unwrap();
                        assert_eq!(p.selected, 0);
                        assert_eq!(p.chosen(), Some(crate::palette::Action::Answer(answer.clone())));
                        ws.palette_accept(window, cx);
                        ws.run_pending(window, cx);
                    })
                    .unwrap()
            });
            let id = rt.block_on(receive_question_reply(&mut peer, &answer));
            let selection = app.update(|cx| {
                let p = owner.read(cx).unwrap().palette.as_ref().unwrap();
                p.input.read(cx).selected_range()
            });
            app.update(|cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("Lab Beta".into())));
            for key in [
                "tab",
                "shift-tab",
                "up",
                "down",
                "home",
                "end",
                "left",
                "shift-left",
                "ctrl-a",
                "ctrl-v",
                "d",
                "enter",
            ] {
                type_keys(owner, app, &[key]);
                app.update(|cx| {
                    let p = owner.read(cx).unwrap().palette.as_ref().unwrap();
                    assert_eq!(p.selected, 0, "highlight after {key}");
                    assert_eq!(p.query(cx), "Lab", "text after {key}");
                    assert_eq!(p.input.read(cx).selected_range(), selection, "text selection after {key}");
                });
            }
            rt.block_on(async {
                assert!(tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err());
                reply_result(&mut peer, id, None).await;
            });
            settle_reply(&rt, app, owner, |ws| ws.script_questions.queue.shown.is_none());
            app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        ws.settle_prompts(window, cx);
                        assert!(!ws.has_script_question_card());
                    })
                    .unwrap();
            });
        },
    );
}

fn check_question_focus_during_reply(test: &'static str, command: Command, layout: crate::settings::ToolbarLayout) {
    with_test_clipboard_workspace_at(module_path!(), test, "/lab/question.sock", move |owner, app| {
        allow_local_questions();
        let (rt, mut peer, field) = app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = crate::workspace::tests::bootstrap_test_terminal_peer(ws);
                    ws.settings.toolbar_layout = layout;
                    if command == Command::FocusTabFilter {
                        ws.sidebar_open = false;
                    }
                    if command == Command::Find {
                        let terminal = ghostty_vt::terminal::Terminal::new(Default::default()).unwrap();
                        let pane = rex_core::pane::Pane::for_terminal(terminal).unwrap();
                        crate::workspace::tests::install_test_mirror(ws, "b1", pane);
                        assert_eq!(ws.main_focused_block(), Some("b1"));
                        assert!(ws.terminals.contains("b1"));
                    }
                    show_question(ws, window, cx);
                    let field = ws.palette.as_ref().unwrap().input.clone();
                    field.update(cx, |input, cx| input.set_value("invalid", window, cx));
                    ws.answer_prompt(&Answer::Text("invalid".into()), cx);
                    (rt, peer, field)
                })
                .unwrap()
        });
        let id = rt.block_on(receive_answer(&mut peer, "invalid"));
        app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    let sidebar_was_open = ws.sidebar_open;
                    ws.command_in(command, window, cx);
                    assert!(field.read(cx).focus_handle(cx).is_focused(window));
                    assert_eq!(ws.sidebar_open, sidebar_was_open);
                    assert!(!ws.activity_open());
                    assert!(!ws.switcher_is_open());
                    assert!(!ws.sidebar_state.filter_focused);
                    assert!(ws.stage_rename().is_none());
                    assert!(ws.surface.find.is_none());
                })
                .unwrap();
        });
        rt.block_on(reply_result(&mut peer, id, Some("bad_request")));
        settle_reply(&rt, app, owner, |ws| ws.script_question_reply_notice().is_some_and(|(_, danger)| danger));
        type_keys(owner, app, &["ctrl-a", "x"]);
        app.update(|cx| assert_eq!(field.read(cx).value().as_ref(), "x"));
    });
}

#[::core::prelude::v1::test]
fn activity_does_not_take_focus_from_a_sending_question() {
    use crate::settings::ToolbarLayout;
    for layout in [ToolbarLayout::Above, ToolbarLayout::Left] {
        check_question_focus_during_reply(
            "activity_does_not_take_focus_from_a_sending_question",
            Command::ViewActivity,
            layout,
        );
    }
}

#[::core::prelude::v1::test]
fn session_switcher_does_not_take_focus_from_a_sending_question() {
    check_question_focus_during_reply(
        "session_switcher_does_not_take_focus_from_a_sending_question",
        Command::OpenSessions,
        crate::settings::ToolbarLayout::Above,
    );
}

#[::core::prelude::v1::test]
fn sidebar_filter_does_not_take_focus_from_a_sending_question() {
    check_question_focus_during_reply(
        "sidebar_filter_does_not_take_focus_from_a_sending_question",
        Command::FocusTabFilter,
        crate::settings::ToolbarLayout::Left,
    );
}

#[::core::prelude::v1::test]
fn inline_rename_does_not_take_focus_from_a_sending_question() {
    check_question_focus_during_reply(
        "inline_rename_does_not_take_focus_from_a_sending_question",
        Command::RenameSession,
        crate::settings::ToolbarLayout::Left,
    );
}

#[::core::prelude::v1::test]
fn find_does_not_take_focus_from_a_sending_question() {
    check_question_focus_during_reply(
        "find_does_not_take_focus_from_a_sending_question",
        Command::Find,
        crate::settings::ToolbarLayout::Above,
    );
}

#[::core::prelude::v1::test]
fn a_withdrawn_question_keeps_the_next_keys_out_of_the_pane() {
    with_test_clipboard_workspace_at(
        module_path!(),
        "a_withdrawn_question_keeps_the_next_keys_out_of_the_pane",
        "/lab/question.sock",
        |owner, app| {
            use futures::StreamExt;
            allow_local_questions();
            let (rt, mut peer) = app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        let (rt, _, peer) = crate::workspace::tests::bootstrap_test_terminal_peer(ws);
                        show_question(ws, window, cx);
                        (rt, peer)
                    })
                    .unwrap()
            });
            type_keys(owner, app, &["d", "r", "a", "f", "t"]);
            app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        assert_eq!(ws.palette.as_ref().unwrap().query(cx), "draft");
                        ws.prompt_ended(ws.accepted_epoch(), &json!({"call_id":"question", "reason":"answered"}), cx);
                        ws.settle_prompts(window, cx);
                        assert!(!ws.has_script_question_card());
                    })
                    .unwrap()
            });
            type_keys(owner, app, &["q", "enter", "ctrl-shift-p"]);
            app.update(|cx| {
                let ws = owner.read(cx).unwrap();
                assert!(ws.palette.is_none());
                assert!(ws.toast.as_ref().is_some_and(|t| t.text.contains("question ended")));
            });
            assert!(rt.block_on(async { tokio::time::timeout(Duration::from_millis(50), peer.next()).await }).is_err());
        },
    );
}

#[::core::prelude::v1::test]
fn late_answer_cannot_close_a_replacement_question() {
    with_test_clipboard_workspace_at(
        module_path!(),
        "late_answer_cannot_close_a_replacement_question",
        "/lab/question.sock",
        |owner, app| {
            allow_local_questions();
            let (rt, mut peer) = app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        let (rt, _, peer) = crate::workspace::tests::bootstrap_test_terminal_peer(ws);
                        show_question(ws, window, cx);
                        ws.answer_prompt(&Answer::Text("late".into()), cx);
                        ws.prompt_ended(ws.accepted_epoch(), &json!({"call_id":"question"}), cx);
                        ws.settle_prompts(window, cx);
                        show_question(ws, window, cx);
                        (rt, peer)
                    })
                    .unwrap()
            });
            rt.block_on(async {
                let id = receive_answer(&mut peer, "late").await;
                reply_result(&mut peer, id, Some("not_found")).await;
            });
            settle_reply(&rt, app, owner, |ws| {
                ws.toast.as_ref().is_some_and(|t| t.text.starts_with("That question ended"))
            });
            app.update(|cx| {
                let ws = owner.read(cx).unwrap();
                assert!(ws.has_script_question_card());
                assert!(ws.script_question_reply_notice().is_none());
            });
        },
    );
}

#[::core::prelude::v1::test]
fn an_unanswered_reply_is_not_sent_again() {
    with_test_clipboard_workspace_at(
        module_path!(),
        "an_unanswered_reply_is_not_sent_again",
        "/lab/question.sock",
        |owner, app| {
            use futures::StreamExt;
            allow_local_questions();
            let (rt, mut peer) = app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        let (rt, peer) =
                            crate::workspace::tests::install_test_terminal_peer_with_short_reply_deadline(ws);
                        show_question(ws, window, cx);
                        ws.answer_prompt(&Answer::Text("unanswered".into()), cx);
                        (rt, peer)
                    })
                    .unwrap()
            });
            rt.block_on(receive_answer(&mut peer, "unanswered"));
            settle_reply(&rt, app, owner, |ws| {
                ws.toast.as_ref().is_some_and(|t| t.text.starts_with("Couldn't confirm your answer"))
            });
            app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        ws.settle_prompts(window, cx);
                        assert!(!ws.has_script_question_card());
                        ws.answer_prompt(&Answer::Text("unanswered".into()), cx);
                    })
                    .unwrap()
            });
            rt.block_on(async {
                assert!(tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err());
            });
        },
    );
}

#[::core::prelude::v1::test]
fn question_labels_preserve_names_and_never_resolve_an_ambiguous_grant() {
    with_test_workspace(
        module_path!(),
        "question_labels_preserve_names_and_never_resolve_an_ambiguous_grant",
        |workspace, cx| {
            let file = write_hosts(json!([
                {"id": "first", "name": "Build", "address": "build.test"},
                {"id": "second", "name": "Build", "address": "other.test"},
                {"id": "paused", "name": "Paused", "address": "/lab/paused.sock#marker", "paused": true},
                {"id": "collision", "name": "/lab/fixture.sock", "address": "/lab/fixture.sock"},
                {"id": "alias-a", "name": "A", "address": "/lab/fixture.sock#marker"},
                {"id": "alias-b", "name": "B", "address": "unix:///lab/fixture.sock#marker"},
            ]));
            let (rt, local) = workspace.update(cx, |ws, _, _| (ws.rt.clone(), ws.local_server.clone())).unwrap();
            for (address, name) in [
                (local.as_str(), "This Computer"),
                ("wss://BUILD.TEST:443/", "Build"),
                ("other.test", "Build (2)"),
                ("plain.test", "plain.test"),
                ("/lab/paused.sock#marker", "/lab/paused.sock"),
                ("/lab/fixture.sock#marker", "/lab/fixture.sock (2)"),
            ] {
                workspace
                    .update(cx, |_, window, cx| {
                        window.replace_root(cx, |window, cx| {
                            let mut ws = test_workspace_root_at(&rt, address, window, cx);
                            ws.local_server = local.clone();
                            ws.settings = Settings::load_from_path(&file);
                            ws.started_via_cli_server = true;
                            ws
                        });
                    })
                    .unwrap();
                workspace.update(cx, |ws, _, _| assert_eq!(ws.question_host_name(), name)).unwrap();
            }
            workspace
                .update(cx, |ws, _, _| {
                    let source = ws.question_attachment();
                    assert_eq!(ws.question_permission(&source), (false, None));
                })
                .unwrap();
        },
    );
}

fn source(incarnation: u64, connection: u64) -> Source {
    Source { workspace: 1.into(), incarnation, connection }
}

#[test]
fn a_new_unsaved_attachment_gets_its_own_grant_control() {
    let mut notices = QuestionNotices::default();
    let mut refuse = |target: &GrantTarget, endpoint: &str, source: &Source| {
        notices.first_refusal(endpoint.to_owned(), target, source)
    };
    let first = source(1, 1);
    let next = source(1, 2);
    assert!(refuse(&GrantTarget::Attachment, "unsaved", &first));
    assert!(!refuse(&GrantTarget::Attachment, "unsaved", &first));
    assert!(refuse(&GrantTarget::Attachment, "unsaved", &next));
    assert!(refuse(&GrantTarget::Local, "local", &first));
    assert!(!refuse(&GrantTarget::Local, "local", &next));
}

impl Queue {
    fn open(&mut self, explicit: bool, defer: bool, now: Instant) -> Option<Prompt> {
        self.open_on(SurfaceKey::Main, explicit, defer, now).map(|(prompt, _)| prompt)
    }
}

fn add(q: &mut Queue, s: &Source, id: &str, overlay: bool, now: Instant) -> Result<(), Call> {
    let prompt = Prompt::parse(&json!({"call_id": id, "prompt": {"kind": "input"}})).unwrap();
    q.enqueue(Call { source: s.clone(), id: id.into(), deadline: None }, prompt, None, overlay, now)
}

#[test]
fn only_an_interrupted_editor_waits_for_a_half_second_pause() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let key = SurfaceKey::Main;
    let s = source(1, 1);
    let mut q = Queue::default();
    add(&mut q, &s, "ask", false, start).unwrap();
    add(&mut q, &s, "waiting", false, start).unwrap();
    q.open(true, false, start).unwrap();
    q.end(&s, "waiting");
    assert!(!q.swallow(key, start));
    q.reconcile(None, false, start);
    assert!(q.swallow(key, at(80)));
    assert!(q.swallow(key, at(579)));
    assert!(!q.swallow(key, at(1079)));
    add(&mut q, &s, "sending", false, at(1100)).unwrap();
    q.open(true, false, at(1100)).unwrap();
    q.shown.as_mut().unwrap().reply = ReplyState::Submitting;
    q.end(&s, "sending");
    assert!(!q.swallow(key, at(1101)));
}

#[test]
fn a_pane_key_defers_at_999_ms_but_not_1000_and_waiting_does_not_steal_focus_later() {
    let start = Instant::now();
    let s = source(1, 1);
    let at = |ms| start + Duration::from_millis(ms);
    for (ms, opens) in [(999, false), (1000, true)] {
        let mut q = Queue { last_key: Some(start), ..Queue::default() };
        add(&mut q, &s, "ask", false, at(ms)).unwrap();
        // Rendering after inactivity doesn't undo the choice made at receipt.
        assert_eq!(q.open(false, false, at(1100)).is_some(), opens);
        if !opens {
            assert_eq!(q.open(true, false, at(1100)).unwrap().call_id, "ask");
        }
    }
    let mut q = Queue::default();
    add(&mut q, &s, "idle", false, start).unwrap();
    assert!(q.open(false, false, start).is_some());
}

#[test]
fn overlays_and_pane_keys_are_also_checked_just_before_display() {
    let start = Instant::now();
    let s = source(1, 1);
    for (overlay_at_receipt, overlay_at_draw, key_between) in
        [(true, false, false), (false, true, false), (false, false, true)]
    {
        let mut q = Queue::default();
        add(&mut q, &s, "ask", overlay_at_receipt, start).unwrap();
        q.last_key = key_between.then_some(start);
        assert!(q.open(false, overlay_at_draw, start).is_none());
        assert!(q.open(false, false, start + Duration::from_secs(5)).is_none());
        assert!(q.open(true, false, start).is_some());
    }
}

#[test]
fn fifteen_more_follow_the_head_and_a_seventeenth_waiting_call_is_refused() {
    let now = Instant::now();
    let s = source(1, 1);
    let mut q = Queue::default();
    add(&mut q, &s, "shown", false, now).unwrap();
    q.open(false, false, now).unwrap();
    for i in 0..WAITING_LIMIT {
        add(&mut q, &s, &i.to_string(), false, now).unwrap();
    }
    let excess = add(&mut q, &s, "excess", false, now).unwrap_err();
    assert_eq!(excess.id, "excess");
    assert!(!q.contains(&s, "excess"));
    assert!(q.open(true, false, now).is_none(), "do not interrupt the displayed question");
    q.end(&s, "shown");
    for i in 0..WAITING_LIMIT {
        assert!(q.open(false, false, now).is_none(), "an earlier question was waiting at receipt");
        let answered = q.open(true, false, now).unwrap();
        assert_eq!(answered.call_id, i.to_string());
        assert_eq!(q.shown.take().unwrap().call.id, answered.call_id);
        assert!(q.shown.take().is_none(), "close has no second reply to send");
    }
    assert!(q.open(true, false, now).is_none());
}

#[::core::prelude::v1::test]
fn a_full_window_says_it_is_busy_only_from_r73() {
    with_test_workspace_at(
        module_path!(),
        "a_full_window_says_it_is_busy_only_from_r73",
        "/lab/question.sock",
        |owner, cx| {
            use crate::workspace::tests::{accept_test_peer_with_revision, install_test_terminal_control};
            use futures::StreamExt;
            use rex_core::control::Control;

            allow_local_questions();
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            for (revision, code) in [(72, "not_supported"), (73, "conflict")] {
                let (ctl, mut peer) = rt.block_on(async {
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let endpoint = format!("http://{}", listener.local_addr().unwrap());
                    let (control, peer) = tokio::join!(
                        Control::connect(&endpoint),
                        accept_test_peer_with_revision(&listener, false, revision)
                    );
                    (control.unwrap().0, peer)
                });
                owner
                    .update(cx, |ws, window, cx| {
                        ws.drop_script_questions();
                        install_test_terminal_control(ws, ctl, rt.handle().clone(), |error| panic!("{error}"));
                        assert_eq!(ws.current_control_revision(), Some(revision));
                        let mut ask = |id: &str, kind| {
                            let request = json!({"call_id": id, "prompt": {"kind": kind, "title": "Lab question"}});
                            ws.prompt_requested(ws.accepted_epoch(), &request, Instant::now(), window, cx);
                        };
                        for i in 0..WAITING_LIMIT {
                            ask(&i.to_string(), "input");
                        }
                        ask("unknown", "form");
                        ask("excess", "input");
                        assert_eq!(ws.script_questions.queue.waiting.len(), WAITING_LIMIT);
                    })
                    .unwrap();
                for (id, code) in [("unknown", "not_supported"), ("excess", code)] {
                    let frame = rt.block_on(async {
                        tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap()
                    });
                    let wire: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                    assert_eq!(wire["method"], "client.reply");
                    let payload = &wire["payload"];
                    assert_eq!((&payload["call_id"], &payload["error"]["code"]), (&json!(id), &json!(code)), "{wire}");
                }
            }
        },
    );
}

#[test]
fn withdrawal_and_expiry_remove_only_the_matching_call_without_a_reply() {
    let now = Instant::now();
    let s = source(1, 1);
    let mut q = Queue::default();
    for id in ["first", "shown", "middle", "expired", "last"] {
        add(&mut q, &s, id, false, now).unwrap();
    }
    q.end(&s, "first");
    q.end(&s, "middle");
    assert_eq!(q.open(true, false, now).unwrap().call_id, "shown");
    q.end(&s, "shown");
    assert!(q.shown.is_none());
    let deadline = now + Duration::from_millis(2);
    q.waiting.front_mut().unwrap().call.deadline = Some(deadline);
    assert_eq!(q.deadline(), Some(deadline));
    assert!(q.reconcile(Some(&s), true, deadline).is_empty());
    assert_eq!(q.deadline(), None);
    assert_eq!(q.open(true, false, deadline).unwrap().call_id, "last");
}

#[test]
fn revocation_does_not_decline_a_question_with_an_answer_in_flight() {
    let now = Instant::now();
    let s = source(1, 1);
    let mut q = Queue::default();
    add(&mut q, &s, "answering", false, now).unwrap();
    q.open(false, false, now).unwrap();
    q.shown.as_mut().unwrap().reply = ReplyState::Submitting;
    add(&mut q, &s, "waiting", false, now).unwrap();
    let declined = q.reconcile(Some(&s), false, now);
    assert_eq!(declined.iter().map(|call| call.id.as_str()).collect::<Vec<_>>(), ["waiting"]);
    assert!(q.is_empty());
}

#[test]
fn revocation_drains_live_calls_once_but_never_replies_on_a_new_connection() {
    let now = Instant::now();
    let old = source(1, 1);
    let new = source(1, 2);
    let other = source(2, 2);
    let mut q = Queue::default();
    add(&mut q, &old, "same-id", false, now).unwrap();
    q.open(false, false, now).unwrap();
    add(&mut q, &old, "waiting", false, now).unwrap();
    assert!(q.reconcile(Some(&new), false, now).is_empty());
    add(&mut q, &new, "same-id", false, now).unwrap();
    q.end(&old, "same-id");
    q.end(&other, "same-id");
    assert_eq!(q.open(false, false, now).unwrap().call_id, "same-id");
    add(&mut q, &new, "waiting", false, now).unwrap();
    let declined = q.reconcile(Some(&new), false, now);
    assert_eq!(declined.len(), 2);
    assert_eq!(
        declined[0].decline(REFUSED),
        json!({"call_id":"same-id", "error":{
            "code":"not_supported", "message":"script questions are not allowed from this host"
        }})
    );
    assert_eq!(declined[1].id, "waiting");
    assert!(q.reconcile(Some(&new), false, now).is_empty());
    assert!(q.shown.is_none());
}
