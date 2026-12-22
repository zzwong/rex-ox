use super::*;
use crate::{
    remote::Plan,
    settings::LastTabClosing,
    tab_menu::{Item, Place},
    workspace::{
        session_end::ClosesWith,
        tests::{
            bootstrap_test_display, install_test_terminal_control, reinstall_test_control_at_accepted_epoch,
            show_test_snapshot, with_test_native_input_workspace,
        },
    },
};
use gpui_kit::{VisualTestContext, WindowHandle};
use std::collections::BTreeMap;

const PANE: &str = "w-pane";

/// A synthetic Rex that keeps each session's revision and tabs, and records what it was asked.
struct Lab {
    rt: tokio::runtime::Runtime,
    ctl: Control,
    peer: TestPeer,
    messages: mpsc::UnboundedReceiver<Msg>,
    sessions: BTreeMap<&'static str, (u64, Vec<&'static str>)>,
    calls: Vec<(String, Value)>,
    /// How Rex answers the move: "moved", "unclear" (it moved, but the reply doesn't say so) or "refused".
    reply: &'static str,
    detached: bool,
    peer_tab: bool,
    omits_tabs: bool,
    /// Ends the source before the window's switch to the destination can land.
    ends_during_switch: bool,
    /// Runs once, before the lab answers this method for the source.
    before: Option<(&'static str, Change)>,
}

type Handle = WindowHandle<Workspace>;
type Change = fn(&mut Workspace);

fn lab(name: &str, run: impl FnOnce(Handle, &mut VisualTestContext, &mut Lab)) {
    with_test_native_input_workspace(module_path!(), name, |handle, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, peer) = rt.block_on(test_control_peer());
        let (tx, messages) = mpsc::unbounded_channel();
        let (queue, jobs) = ordered_queue::channel();
        let mut lab = Lab {
            rt,
            ctl: ctl.clone(),
            peer,
            messages,
            sessions: BTreeMap::from([("s", (6, vec!["w"])), ("d", (10, vec!["d1"]))]),
            calls: Vec::new(),
            reply: "moved",
            detached: false,
            peer_tab: false,
            omits_tabs: false,
            ends_during_switch: false,
            before: None,
        };
        let attachments = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
        handle
            .update(cx, |ws, window, cx| {
                install_test_terminal_control(ws, ctl.clone(), lab.rt.handle().clone(), |_| ());
                bootstrap_test_display(ws, "s", ctl.connection());
                ws.ordered_tx = Some(queue);
                ws.msg_tx = tx.clone();
                ws.attachments = Some(attachments.clone());
                ws.terminals.install_test_follower(PANE);
                show_test_snapshot(ws, lab.view("s"));
                load_sessions(ws, &["s", "d"]);
                window.activate_window();
                ws.surface.focus.focus(window, cx);
                drop(lab.rt.spawn(run_ordered(jobs, ctl.clone(), attachments, tx, ws.incarnation())));
            })
            .unwrap();
        run(handle, cx, &mut lab);
        ctl.close();
    });
}

impl Lab {
    fn view(&self, session: &str) -> Value {
        let (revision, tabs) = &self.sessions[session];
        let window = |tab: &&str| {
            let pane = format!("{tab}-pane");
            json!({"window_id":tab, "focused_block_id":pane, "layers":[{
                "kind":"tiled", "layout":{"block_id":pane},
                "blocks":[{"block_id":pane, "flavor":rex_core::session::SHELL_FLAVOR, "ui":["terminal"]}]
            }]})
        };
        let windows: Vec<_> = tabs.iter().map(window).collect();
        // The destination shows its own tab until it is asked for the moved one.
        let moved = self.sent("session.focus_window") > 0 && session == "d";
        let active = if moved { Some(&"w") } else { tabs.first() };
        let mut view = json!({"session_id":session, "revision":revision, "active_window_id":active, "windows":windows});
        if tabs.is_empty() && self.omits_tabs {
            view.as_object_mut().unwrap().remove("windows");
        }
        view
    }

    fn answer(&mut self, method: &str, payload: &Value) -> Result<Value, Value> {
        let session = payload["session_id"].as_str().unwrap_or_default();
        if method.starts_with("session.") && !session.is_empty() && !self.sessions.contains_key(session) {
            return Err(json!({"code":"session_not_found", "message":"gone"}));
        }
        Ok(match method {
            "session.view" => self.view(session),
            "session.attach" => json!({"view":self.view(session)}),
            "session.list" => {
                let entries: Vec<_> = self.sessions.keys().map(|id| json!({"session_id":id, "label":id})).collect();
                json!({"sessions":entries})
            }
            "session.list_blocks" if self.detached => json!({"blocks":[{"block_id":"kept", "placement":"detached"}]}),
            "session.list_blocks" => json!({"blocks":null}),
            "session.transfer_window" if self.reply == "refused" => {
                return Err(json!({"code":"conflict", "message":"refused"}));
            }
            "session.transfer_window" => {
                assert_eq!(*payload, mutation());
                let source = self.sessions.get_mut("s").unwrap();
                source.0 += 1;
                source.1.retain(|tab| *tab != "w");
                let revision = source.0;
                if self.peer_tab {
                    *source = (revision + 1, vec!["peer"]);
                }
                self.sessions.insert("d", (11, vec!["d1", "w"]));
                if self.reply == "moved" { json!({"revision":revision, "to_revision":11}) } else { json!({}) }
            }
            _ => json!({}),
        })
    }

    /// Answers requests and delivers replies until both sides are quiet.
    fn settle(&mut self, ws: Handle, cx: &mut VisualTestContext) {
        loop {
            let next = self.rt.block_on(async {
                let either = async {
                    tokio::select! {
                        Some(msg) = self.messages.recv() => Ok(msg),
                        Some(Ok(frame)) = self.peer.next() => Err(frame),
                    }
                };
                tokio::time::timeout(Duration::from_millis(150), either).await
            });
            let rpc: Value = match next {
                Err(_) => break,
                Ok(Ok(msg)) => {
                    ws.update(cx, |ws, _, cx| ws.on_msg(msg, cx)).unwrap();
                    continue;
                }
                Ok(Err(frame)) => serde_json::from_str(frame.to_text().unwrap()).unwrap(),
            };
            let (method, payload) = (rpc["method"].as_str().unwrap().to_owned(), rpc["payload"].clone());
            if payload["session_id"] == "s"
                && self.calls.iter().any(|(sent, _)| sent == "session.transfer_window")
                && let Some((_, change)) = self.before.take_if(|(awaited, _)| *awaited == method)
            {
                ws.update(cx, |ws, _, _| change(ws)).unwrap();
            }
            let ends = method == "session.destroy" || (self.ends_during_switch && method == "session.focus_window");
            let mut response = json!({"type":"response", "id":rpc["id"], "seq":0});
            match self.answer(&method, &payload) {
                Ok(value) => response["payload"] = value,
                Err(error) => response["error"] = error,
            }
            self.calls.push((method, payload));
            if ends {
                self.sessions.remove("s");
                let event = json!({"type":"session_destroyed", "payload":{"session_id":"s"}});
                let (connection, received_at) = (self.ctl.connection(), Instant::now());
                let event = control::Event::Server { connection, seq: 100, event, received_at };
                ws.update(cx, |ws, window, cx| ws.on_event(event, window, cx)).unwrap();
            }
            self.rt.block_on(send(&mut self.peer, response));
        }
        cx.run_until_parked();
    }

    fn sent(&self, method: &str) -> usize {
        self.calls.iter().filter(|(sent, _)| sent == method).count()
    }

    fn assert_closed(&self, closed: bool, case: &str) {
        assert_eq!(self.sent("session.transfer_window"), 1, "{case}: one move");
        assert_eq!(self.sent("session.destroy"), usize::from(closed), "{case}: {:?}", self.calls);
        assert_eq!(self.sessions.contains_key("s"), !closed, "{case}");
    }
}

fn next(ws: Handle, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, window, cx| ws.command_in(Command::MoveTabToSession(true), window, cx)).unwrap();
}

fn assert_follows(ws: Handle, cx: &mut VisualTestContext, lab: &mut Lab) {
    ws.update(cx, |ws, window, _| {
        assert_eq!((ws.shown_id(), ws.main_tab_id()), ("d", Some("w")));
        assert!(!ws.is_switching() && !ws.was_destroyed());
        assert!(ws.surface.focus.is_focused(window));
        ws.terminals.install_test_follower(PANE);
    })
    .unwrap();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    lab.settle(ws, cx);
    lab.calls.clear();
    cx.simulate_keystrokes("j");
    lab.settle(ws, cx);
    let keys: Vec<_> = lab.calls.iter().filter(|(method, _)| method == "client.key").collect();
    assert!(
        matches!(keys[..], [(_, key)] if key["session_id"] == "d" && key["block_id"].is_null()),
        "typing did not reach the destination's focus: {:?}",
        lab.calls
    );
}

fn follows_then_closes(name: &str, start: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)) {
    lab(name, |ws, cx, lab| {
        ws.update(cx, start).unwrap();
        lab.settle(ws, cx);
        lab.assert_closed(true, name);
        let at = |method| lab.calls.iter().position(|(sent, _)| sent == method).unwrap();
        assert!(at("session.focus_window") < at("session.destroy"), "{:?}", lab.calls);
        assert_eq!(lab.calls[at("session.destroy")].1, json!({"session_id":"s"}));
        assert_follows(ws, cx, lab);
    });
}

macro_rules! cases {
    ($run:ident: $($test:ident: $case:expr;)+) => {
        $(#[::core::prelude::v1::test]
        fn $test() { $run(stringify!($test), $case); })+
    };
}

cases! { follows_then_closes:
    the_next_session_command_moves_the_only_tab: |ws, window, cx| {
        ws.command_in(Command::MoveTabToSession(true), window, cx);
    };
    a_remote_request_moves_the_only_tab: |ws, window, cx| {
        ws.perform(Plan::Command { command: Command::MoveTabToSession(false), block: None }, window, cx).unwrap();
    };
    the_tab_menus_picker_moves_the_only_tab: |ws, window, cx| {
        ws.open_tab_menu("w", Place::Toolbar, gpui_kit::point(gpui_kit::px(40.), gpui_kit::px(50.)), window, cx);
        ws.run_tab_item(Item::MoveToSession, window, cx);
        ws.palette_accept(window, cx);
    };
}

#[::core::prelude::v1::test]
fn a_source_that_ends_before_the_switch_lands_still_ends_on_the_moved_tab() {
    lab("a_source_that_ends_before_the_switch_lands_still_ends_on_the_moved_tab", |ws, cx, lab| {
        lab.ends_during_switch = true;
        next(ws, cx);
        lab.settle(ws, cx);
        assert_eq!(lab.sent("session.destroy"), 0);
        assert_follows(ws, cx, lab);
    });
}

/// Moves the front tab and expects the source to stay open.
fn stays(name: &str, arrange: fn(&mut Workspace, &mut Lab)) {
    lab(name, |ws, cx, lab| {
        ws.update(cx, |ws, _, _| arrange(ws, lab)).unwrap();
        next(ws, cx);
        lab.settle(ws, cx);
        assert!(lab.before.is_none(), "the change never happened: {:?}", lab.calls);
        lab.assert_closed(false, name);
        let shown = if lab.reply == "moved" { "d" } else { "s" };
        ws.update(cx, |ws, _, _| assert_eq!(ws.shown_id(), shown)).unwrap();
    });
}

cases! { stays:
    keep_session_leaves_the_emptied_session: |ws, _| ws.implicit_end.update(LastTabClosing::KeepSession);
    a_detached_pane_keeps_the_emptied_session: |_, lab| lab.detached = true;
    another_clients_tab_keeps_the_session: |_, lab| lab.peer_tab = true;
    a_view_that_omits_its_tabs_is_not_proof: |_, lab| lab.omits_tabs = true;
    a_session_with_more_tabs_stays: |ws, lab| {
        lab.sessions.insert("s", (7, vec!["w", "other"]));
        show_test_snapshot(ws, lab.view("s"));
    };
    an_unconfirmed_only_tab_move_closes_nothing: |_, lab| lab.reply = "unclear";
    a_refused_only_tab_move_closes_nothing: |_, lab| lab.reply = "refused";
    choosing_keep_session_before_the_close_keeps_it: |_, lab| {
        lab.before = Some(("session.list_blocks", |ws| ws.implicit_end.update(LastTabClosing::KeepSession)));
    };
    choosing_keep_then_close_session_during_the_first_read_keeps_it: |_, lab| {
        lab.before = Some(("session.view", |ws| {
            ws.implicit_end.update(LastTabClosing::KeepSession);
            ws.implicit_end.update(LastTabClosing::CloseSession);
        }));
    };
}

#[::core::prelude::v1::test]
fn a_connection_replaced_during_the_first_read_closes_nothing() {
    lab("a_connection_replaced_during_the_first_read_closes_nothing", |ws, cx, lab| {
        lab.before = Some(("session.view", reinstall_test_control_at_accepted_epoch));
        next(ws, cx);
        lab.settle(ws, cx);
        assert!(lab.before.is_none());
        lab.assert_closed(false, "replaced");
        assert_eq!(lab.sent("session.list_blocks"), 0, "{:?}", lab.calls);
    });
}

#[::core::prelude::v1::test]
fn a_window_launched_for_the_session_outlives_it() {
    lab("a_window_launched_for_the_session_outlives_it", |ws, cx, lab| {
        ws.update(cx, |ws, _, _| {
            ws.closes_with_session = ClosesWith::Session { id: "s".into(), block: Some(PANE.into()) };
        })
        .unwrap();
        next(ws, cx);
        // Navigating away cancels the follow, so the window still shows the session when it ends.
        ws.update(cx, |ws, _, _| ws.choose_switch_target()).unwrap();
        lab.settle(ws, cx);
        lab.assert_closed(true, "launched");
        ws.update(cx, |ws, _, _| {
            assert_eq!(ws.closes_with_session, ClosesWith::Never);
            assert_eq!(ws.shown_id(), "d");
        })
        .expect("the window closed with the session its program left");
    });
}

#[::core::prelude::v1::test]
fn an_undo_close_hold_delays_the_close() {
    lab("an_undo_close_hold_delays_the_close", |ws, cx, lab| {
        let attachments = ws.update(cx, |ws, _, _| ws.attachments.clone().unwrap()).unwrap();
        lab.rt.block_on(async {
            let mut held = attachments.begin(lab.ctl.connection()).await.unwrap();
            let closed = (Ok(json!({"revision":6})), None);
            held.finish_close("session.close_window", "s", Duration::from_secs(61), closed).await.unwrap();
        });
        next(ws, cx);
        lab.settle(ws, cx);
        lab.assert_closed(false, "held");
        ws.update(cx, |ws, _, _| assert_eq!(ws.shown_id(), "d")).unwrap();
        let connection = lab.ctl.connection();
        lab.rt.spawn(async move { attachments.begin(connection).await.unwrap().clear_history().await });
        lab.settle(ws, cx);
        lab.assert_closed(true, "expired");
    });
}

#[::core::prelude::v1::test]
fn move_tab_to_new_window_still_refuses_the_only_tab() {
    lab("move_tab_to_new_window_still_refuses_the_only_tab", |ws, cx, lab| {
        ws.update(cx, |ws, window, cx| {
            ws.command_in(Command::MoveTabToNewWindow, window, cx);
            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), TabMoveUnavailable::OnlyTab.message());
            let scope = ws.tab_transfer_scope().unwrap();
            let drop = ws.check_tab_drop(Some(&scope), "s", "w", &scope.host, "d", false);
            assert_eq!(drop, Err(NotSent::Unavailable(TabMoveUnavailable::OnlyTab)));
        })
        .unwrap();
        lab.settle(ws, cx);
        assert_eq!(lab.sent("session.transfer_window"), 0);
    });
}
