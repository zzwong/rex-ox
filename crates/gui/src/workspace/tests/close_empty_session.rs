use std::time::Duration;

use futures::StreamExt;
use gpui_kit::{
    KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, PromptLevel, VisualTestContext, WindowHandle, point,
    px,
};
use rex_core::session::SessionEntry;
use serde_json::{Value, json};
use tokio::{runtime::Runtime, time::timeout};

use super::{
    TestOrderedQueue, TestPeer, bootstrap_test_terminal_peer, drag_resize, focused_pane_view,
    install_test_ordered_queue, install_test_switch, start_ordered_worker, with_test_native_input_workspace,
};
use crate::{
    palette::{Action, Mode},
    settings::ClosePolicy,
    workspace::{Command, Msg, Workspace},
};

struct Fixture<'a> {
    rt: Runtime,
    peer: TestPeer,
    closes: TestOrderedQueue,
    workspace: WindowHandle<Workspace>,
    cx: &'a mut VisualTestContext,
}

fn empty_view(session: &str, revision: u64) -> Value {
    json!({"session_id": session, "revision": revision, "active_window_id": null, "windows": []})
}

/// A window on "fixture", with an empty session "other" beside it.
fn showing(name: &str, view: Value, test: impl FnOnce(Fixture)) {
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        let (rt, _listener, peer, closes) = workspace
            .update(cx, |ws, window, cx| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                assert!(install_test_switch(ws, "fixture", view, cx));
                let entries = [("fixture", "Fixture"), ("other", "Other")]
                    .map(|(id, label)| SessionEntry { id: id.into(), label: label.into() });
                ws.sessions.load(entries.into(), 0, ws.sessions.epoch());
                ws.sidebar_state.snapshot_view("other", &empty_view("other", 7), true);
                ws.surface.focus.focus(window, cx);
                let closes = install_test_ordered_queue(ws);
                (rt, listener, peer, closes)
            })
            .unwrap();
        test(Fixture { rt, peer, closes, workspace, cx });
    });
}

fn empty_session(name: &str, test: impl FnOnce(Fixture)) {
    showing(name, empty_view("fixture", 1), test);
}

impl Fixture<'_> {
    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    fn choose(&mut self) {
        self.workspace.update(self.cx, |ws, window, cx| ws.command_in(Command::CloseSession, window, cx)).unwrap();
        self.settle();
    }

    fn choose_in_palette(&mut self) {
        self.workspace
            .update(self.cx, |ws, window, cx| {
                ws.open_palette(Mode::Commands, window, cx);
                let palette = ws.palette.as_mut().unwrap();
                let found = (0..1000).any(|row| {
                    palette.selected = row;
                    palette.chosen() == Some(Action::Run(Command::CloseSession))
                });
                assert!(found, "Close Session is in the list");
                ws.palette_accept(window, cx);
            })
            .unwrap();
        self.settle();
    }

    fn choose_in_row_menu(&mut self, session: &str) {
        let at = point(px(50.0), px(55.0));
        self.workspace.update(self.cx, |ws, window, cx| ws.open_session_menu(session, at, window, cx)).unwrap();
        for key in ["up", "enter"] {
            let key = Keystroke::parse(key).unwrap();
            self.workspace.update(self.cx, |ws, window, cx| ws.tab_menu_key(&key, false, window, cx)).unwrap();
        }
        self.settle();
    }

    fn asks(&mut self) -> bool {
        self.workspace.update(self.cx, |_, window, _| window.has_active_prompt()).unwrap()
    }

    fn stage_has_keys(&mut self) -> bool {
        self.workspace.update(self.cx, |ws, window, _| ws.surface.focus.is_focused(window)).unwrap()
    }

    fn press(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }

    fn release_enter(&mut self) {
        let keystroke = Keystroke::parse("enter").unwrap();
        self.cx.simulate_event(KeyUpEvent { keystroke });
        self.settle();
    }

    fn click(&mut self, button: &'static str) {
        let button = self.cx.debug_bounds(button).expect("the question's button");
        self.cx.simulate_click(button.center(), Modifiers::default());
        self.settle();
    }

    fn wait(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
    }

    /// The session on the close queue.
    fn closed(&mut self) -> Option<String> {
        let (method, payload, _) = self.closes.take_close()?;
        assert_eq!(method, "session.destroy");
        let session = payload["session_id"].as_str().unwrap().to_owned();
        assert!(self.workspace.update(self.cx, |ws, _, _| ws.ending.remove(&session)).unwrap());
        Some(session)
    }

    fn sent(&mut self) -> Vec<Value> {
        let peer = &mut self.peer;
        self.rt.block_on(async {
            let mut sent = Vec::new();
            while let Ok(Some(Ok(message))) = timeout(Duration::from_millis(100), peer.next()).await {
                sent.push(serde_json::from_str(&message.into_text().unwrap()).unwrap());
            }
            sent
        })
    }
}

#[::core::prelude::v1::test]
fn the_question_opens_at_once_under_every_policy() {
    empty_session("the_question_opens_at_once_under_every_policy", |mut f| {
        for policy in [ClosePolicy::Existing, ClosePolicy::Extended, ClosePolicy::Busy, ClosePolicy::Always] {
            f.workspace
                .update(f.cx, |ws, window, cx| {
                    ws.settings.close_policy = policy;
                    ws.command_in(Command::CloseSession, window, cx);
                })
                .unwrap();
            assert!(f.asks(), "{policy:?}: before anything else can take a key");
            f.settle();
            assert_eq!(f.sent(), [] as [Value; 0], "{policy:?}: it asks Rex nothing first");
            f.wait(300);
            f.click("keep-running");
            assert!(!f.asks() && f.closed().is_none(), "{policy:?}");
            f.choose();
            f.wait(300);
            f.click("confirm-close-policy");
            assert!(!f.asks());
            assert_eq!(f.closed().as_deref(), Some("fixture"), "{policy:?}");
        }
    });
}

#[::core::prelude::v1::test]
fn a_quick_second_press_does_not_answer() {
    empty_session("a_quick_second_press_does_not_answer", |mut f| {
        let routes: [fn(&mut Fixture); 3] =
            [|f| f.choose(), |f| f.choose_in_palette(), |f| f.choose_in_row_menu("fixture")];
        for (route, choose) in routes.into_iter().enumerate() {
            for with_keys in [true, false] {
                choose(&mut f);
                f.press("enter");
                f.press("tab tab");
                let close = f.cx.debug_bounds("confirm-close-policy").unwrap().center();
                let answer = |f: &mut Fixture, held: u64| {
                    if with_keys {
                        f.press("enter");
                        f.wait(held);
                        f.release_enter();
                    } else {
                        f.cx.simulate_mouse_down(close, MouseButton::Left, Modifiers::default());
                        f.wait(held);
                        f.cx.simulate_mouse_up(close, MouseButton::Left, Modifiers::default());
                        f.settle();
                    }
                };
                answer(&mut f, 299);
                answer(&mut f, 1);
                assert!(f.asks() && f.closed().is_none(), "route {route}: nobody has read it yet");
                answer(&mut f, 0);
                assert!(!f.asks(), "route {route}");
                assert_eq!(f.closed().as_deref(), Some("fixture"), "route {route}");
            }
        }
    });
}

#[::core::prelude::v1::test]
fn a_key_held_from_before_does_not_answer() {
    empty_session("a_key_held_from_before_does_not_answer", |mut f| {
        for key in ["space", "enter"] {
            let keystroke = Keystroke::parse(key).unwrap();
            let down = |f: &mut Fixture, is_held| {
                let keystroke = keystroke.clone();
                f.cx.simulate_event(KeyDownEvent { keystroke, is_held, prefer_character_input: false });
                f.settle();
            };
            let up = |f: &mut Fixture| {
                f.cx.simulate_event(KeyUpEvent { keystroke: keystroke.clone() });
                f.settle();
            };
            f.choose();
            f.press("tab tab");
            down(&mut f, false);
            f.wait(300);
            down(&mut f, true);
            up(&mut f);
            assert!(f.asks() && f.closed().is_none(), "{key}: nobody has pressed it since the question could be read");
            down(&mut f, false);
            down(&mut f, true);
            up(&mut f);
            assert_eq!(f.closed().as_deref(), Some("fixture"), "{key}: a new press answers, however long it is held");
        }
    });
}

#[::core::prelude::v1::test]
fn two_enters_in_one_frame_ask_once() {
    empty_session("two_enters_in_one_frame_ask_once", |mut f| {
        f.workspace
            .update(f.cx, |ws, window, cx| {
                ws.command_in(Command::CloseSession, window, cx);
                ws.command_in(Command::CloseSession, window, cx);
            })
            .unwrap();
        f.settle();
        assert!(f.asks());
        assert!(f.workspace.update(f.cx, |ws, _, _| ws.close_policy_pending).unwrap(), "the first one still waits");
        f.press("escape");
        assert!(!f.asks() && f.closed().is_none());
    });
}

#[::core::prelude::v1::test]
fn escape_gives_the_keys_back_to_the_terminal() {
    empty_session("escape_gives_the_keys_back_to_the_terminal", |mut f| {
        let routes: [fn(&mut Fixture); 3] =
            [|f| f.choose(), |f| f.choose_in_palette(), |f| f.choose_in_row_menu("other")];
        for (route, choose) in routes.into_iter().enumerate() {
            choose(&mut f);
            assert!(f.asks() && !f.stage_has_keys(), "route {route}");
            f.press("escape");
            assert!(!f.asks() && f.stage_has_keys(), "route {route}");
            assert_eq!(f.closed(), None);
        }
    });
}

#[::core::prelude::v1::test]
fn a_click_before_the_question_is_painted_leaves_it_the_keys() {
    empty_session("a_click_before_the_question_is_painted_leaves_it_the_keys", |mut f| {
        f.workspace
            .update(f.cx, |ws, window, cx| {
                ws.command_in(Command::CloseSession, window, cx);
                let stage = ws.surface.focus.clone();
                window.defer(cx, move |window, cx| window.focus(&stage, cx));
            })
            .unwrap();
        f.settle();
        assert!(f.asks() && !f.stage_has_keys());
        f.press("escape");
        assert!(!f.asks() && f.closed().is_none());
    });
}

#[::core::prelude::v1::test]
fn a_command_typed_in_another_session_does_not_run() {
    let view = focused_pane_view("com.superlogical.terminal.shell");
    showing("a_command_typed_in_another_session_does_not_run", view, |mut f| {
        let keys = |f: &mut Fixture| -> Vec<Value> {
            let sent = f.sent().into_iter().filter(|request| request["method"] == "client.key");
            sent.map(|request| request["payload"]["key"]["key"].clone()).collect()
        };
        f.press("x");
        assert_eq!(keys(&mut f), ["key_x"], "the terminal takes keys");
        f.choose_in_row_menu("other");
        f.press("enter");
        f.press("y enter");
        assert!(f.asks());
        assert_eq!(keys(&mut f), [] as [Value; 0]);
        f.press("escape");
        f.press("z");
        assert_eq!(keys(&mut f), ["key_z"]);
        assert_eq!(f.closed(), None);
    });
}

#[::core::prelude::v1::test]
fn another_question_keeps_the_keys_it_has() {
    empty_session("another_question_keeps_the_keys_it_has", |mut f| {
        let mut answer = f
            .workspace
            .update(f.cx, |_, window, cx| {
                cx.set_prompt_builder(gpui_kit::fallback_prompt_renderer);
                window.prompt(PromptLevel::Info, "Other", None, &["OK"], cx)
            })
            .unwrap();
        f.settle();
        let focused = f.cx.update(|window, cx| window.focused(cx));
        f.choose();
        assert!(f.cx.debug_bounds("confirm-close-policy").is_none());
        assert_eq!(f.cx.update(|window, cx| window.focused(cx)), focused);
        assert_eq!(answer.try_recv(), Ok(None), "it is still open");
        assert!(!f.workspace.update(f.cx, |ws, _, _| ws.close_policy_pending).unwrap(), "the next one can ask");
    });
}

#[::core::prelude::v1::test]
fn a_session_that_gained_a_tab_stays_open() {
    empty_session("a_session_that_gained_a_tab_stays_open", |mut f| {
        let mut replies = f.workspace.update(f.cx, |ws, _, _| start_ordered_worker(ws, &f.rt)).unwrap();
        for (session, seen, gained) in [("fixture", 1, true), ("other", 7, true), ("fixture", 1, false)] {
            f.choose_in_row_menu(session);
            f.wait(300);
            f.click("confirm-close-policy");
            let mut view = empty_view(session, seen);
            if gained {
                view["revision"] = json!(seen + 1);
                view["windows"] = json!([{"window_id": "new-tab", "layers": []}]);
            }
            let peer = &mut f.peer;
            let closed = f.rt.block_on(async {
                while let Ok(request) = timeout(Duration::from_millis(200), drag_resize::next_request(peer)).await {
                    match request["method"].as_str().unwrap() {
                        "session.attach" => {
                            drag_resize::reply(peer, request["id"].clone(), json!({"view": view})).await
                        }
                        "session.destroy" => return true,
                        _ => drag_resize::reply(peer, request["id"].clone(), json!({})).await,
                    }
                }
                false
            });
            assert_eq!(closed, !gained, "{session}");
            let notice = std::iter::from_fn(|| replies.try_recv().ok()).find_map(|reply| match reply {
                Msg::Status(text) => Some(text),
                _ => None,
            });
            assert_eq!(notice.is_some_and(|text| text.contains("The session changed.")), gained, "{session}");
            f.workspace.update(f.cx, |ws, _, _| ws.ending.clear()).unwrap();
        }
    });
}
