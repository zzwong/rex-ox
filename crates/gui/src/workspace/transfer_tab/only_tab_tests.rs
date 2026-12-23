use super::*;
use crate::{
    remote::Plan,
    settings::{LastTabClosing, ToolbarBehavior, ToolbarLayout},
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
    /// Another client closes the source's other tab after the last check before the move.
    loses_sibling: bool,
    /// What `windows` holds in a view with no tabs, or nothing to leave the key out as Rex does.
    empty: Option<Value>,
    /// The reply to `session.view` for a session with no tabs.
    emptied_view: fn(Value) -> Result<Value, Value>,
    /// The reply to `session.list_clients`, or nothing to refuse it.
    clients: Option<Value>,
    selected: Option<Value>,
    refuses_destroy: bool,
    loses_destroy_reply: bool,
    loses_attach_reply: bool,
    /// Ends the source before the window's switch to the destination can land.
    ends_during_switch: bool,
    /// Runs once, at a point in the cleanup of the source.
    at: Option<(At, Change)>,
}

enum At {
    /// The first read proved the source empty, and the window is about to hear of it.
    Proof,
    Asked(&'static str),
    Answered(&'static str),
}

type Handle = WindowHandle<Workspace>;
type Change = fn(&mut Workspace, &mut Lab, &mut Context<Workspace>);

fn lab(name: &str, run: impl FnOnce(Handle, &mut VisualTestContext, &mut Lab)) {
    lab_on(module_path!(), name, "s", run);
}

fn lab_on(module: &str, name: &str, shown: &str, run: impl FnOnce(Handle, &mut VisualTestContext, &mut Lab)) {
    with_test_native_input_workspace(module, name, |handle, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, peer) = rt.block_on(control::test_support::with_short_reply_deadlines(test_control_peer()));
        let (tx, messages) = mpsc::unbounded_channel();
        let (queue, jobs) = ordered_queue::channel();
        let mut lab = Lab {
            rt,
            ctl: ctl.clone(),
            peer,
            messages,
            sessions: BTreeMap::from([("s", (6, vec!["w"])), ("d", (10, vec!["d1"])), ("x", (3, vec!["x1"]))]),
            calls: Vec::new(),
            reply: "moved",
            detached: false,
            peer_tab: false,
            loses_sibling: false,
            empty: None,
            emptied_view: Ok,
            clients: Some(json!({"clients":null})),
            selected: None,
            refuses_destroy: false,
            loses_destroy_reply: false,
            loses_attach_reply: false,
            ends_during_switch: false,
            at: None,
        };
        let attachments = Attachments::new(ctl.clone(), ctl.connection(), shown.into());
        handle
            .update(cx, |ws, window, cx| {
                install_test_terminal_control(ws, ctl.clone(), lab.rt.handle().clone(), |_| ());
                bootstrap_test_display(ws, shown, ctl.connection());
                ws.ordered_tx = Some(queue);
                ws.msg_tx = tx.clone();
                ws.attachments = Some(attachments.clone());
                ws.terminals.install_test_follower(if shown == "s" { PANE } else { "x1-pane" });
                show_test_snapshot(ws, lab.view(shown));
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
        let selected = self.selected.as_ref().filter(|focus| focus["session_id"] == session);
        let active = selected.map_or(json!(tabs.first()), |focus| focus["window_id"].clone());
        let mut view = json!({"session_id":session, "revision":revision, "active_window_id":active});
        if let Some(windows) = if tabs.is_empty() { self.empty.clone() } else { Some(json!(windows)) } {
            view["windows"] = windows;
        }
        view
    }

    fn answer(&mut self, method: &str, payload: &Value) -> Result<Value, Value> {
        let session = payload["session_id"].as_str().unwrap_or_default();
        if method.starts_with("session.") && !session.is_empty() && !self.sessions.contains_key(session) {
            return Err(json!({"code":"session_not_found", "message":"gone"}));
        }
        Ok(match method {
            "session.view" if self.sessions[session].1.is_empty() => return (self.emptied_view)(self.view(session)),
            "session.view" => self.view(session),
            "session.attach" => json!({"view":self.view(session)}),
            "session.list" => {
                let entries: Vec<_> = self.sessions.keys().map(|id| json!({"session_id":id, "label":id})).collect();
                json!({"sessions":entries})
            }
            "session.list_blocks" => {
                let tabs = self.sessions[session].1.iter();
                let mut blocks: Vec<_> =
                    tabs.map(|tab| json!({"block_id":format!("{tab}-pane"), "window_id":tab})).collect();
                blocks.extend(self.detached.then(|| json!({"block_id":"kept", "placement":"detached"})));
                json!({"blocks":(!blocks.is_empty()).then_some(blocks)})
            }
            "session.list_clients" => {
                return self.clients.clone().ok_or_else(|| json!({"code":"internal", "message":"no list"}));
            }
            "session.detach" if session == "s" => {
                let clients = self.clients.as_mut().and_then(|v| v.get_mut("clients")).and_then(Value::as_array_mut);
                if let Some(clients) = clients {
                    clients.retain(|client| client["client_id"].as_str() != Some(&self.ctl.client_id));
                }
                json!({})
            }
            "session.focus_window" => {
                let tabs = &self.sessions[session].1;
                if !tabs.iter().any(|tab| payload["window_id"] == *tab) {
                    return Err(json!({"code":"not_found", "message":"no such tab"}));
                }
                self.selected = Some(payload.clone());
                json!({})
            }
            "session.destroy" if self.refuses_destroy => return Err(json!({"code":"conflict", "message":"refused"})),
            "session.transfer_window" if self.reply == "refused" => {
                return Err(json!({"code":"conflict", "message":"refused"}));
            }
            "session.transfer_window" => {
                if !self.sessions.contains_key("d") {
                    return Err(json!({"code":"session_not_found", "message":"destination gone"}));
                }
                let mut expected = mutation();
                let slot = payload.get("before_window_id").is_some();
                if slot {
                    expected["before_window_id"] = json!("d1");
                }
                assert_eq!(*payload, expected);
                let source = self.sessions.get_mut("s").unwrap();
                source.0 += 1;
                source.1.retain(|tab| *tab != "w" && !self.loses_sibling);
                let revision = source.0;
                if self.peer_tab {
                    *source = (revision + 1, vec!["peer"]);
                }
                self.sessions.insert("d", (11, if slot { vec!["w", "d1"] } else { vec!["d1", "w"] }));
                if self.reply == "moved" { json!({"revision":revision, "to_revision":11}) } else { json!({}) }
            }
            _ => json!({}),
        })
    }

    fn change(&mut self, ws: Handle, cx: &mut VisualTestContext, due: impl FnOnce(&At) -> bool) {
        if let Some((_, change)) = self.at.take_if(|(at, _)| due(at)) {
            ws.update(cx, |ws, _, cx| change(ws, self, cx)).unwrap();
        }
    }

    /// Another client moves the tab back to the source.
    fn returns(&mut self) {
        self.sessions.insert("s", (8, vec!["w"]));
        self.sessions.insert("d", (12, vec!["d1"]));
    }

    /// Rex ends the source and says so.
    fn end(&mut self, ws: Handle, cx: &mut VisualTestContext) {
        self.sessions.remove("s");
        let event = json!({"type":"session_destroyed", "payload":{"session_id":"s"}});
        let (connection, received_at) = (self.ctl.connection(), Instant::now());
        let event = control::Event::Server { connection, seq: 100, event, received_at };
        ws.update(cx, |ws, window, cx| ws.on_event(event, window, cx)).unwrap();
    }

    /// Answers requests and delivers replies until both sides are quiet, or the window closes.
    fn settle(&mut self, ws: Handle, cx: &mut VisualTestContext) {
        loop {
            let next = self.rt.block_on(async {
                let either = async {
                    tokio::select! {
                        biased;
                        Some(msg) = self.messages.recv() => Ok(msg),
                        Some(Ok(frame)) = self.peer.next() => Err(frame),
                    }
                };
                let waits_for_timeout = self.reply == "lost" || self.loses_destroy_reply || self.loses_attach_reply;
                tokio::time::timeout(Duration::from_millis(if waits_for_timeout { 400 } else { 150 }), either).await
            });
            let rpc: Value = match next {
                Err(_) => break,
                Ok(Ok(msg)) => {
                    if matches!(msg, Msg::MoveEmptied { .. }) {
                        self.change(ws, cx, |at| matches!(at, At::Proof));
                    }
                    if ws.update(cx, |ws, _, cx| ws.on_msg(msg, cx)).is_err() {
                        break;
                    }
                    continue;
                }
                Ok(Err(frame)) => serde_json::from_str(frame.to_text().unwrap()).unwrap(),
            };
            let (method, payload) = (rpc["method"].as_str().unwrap().to_owned(), rpc["payload"].clone());
            let of_source = payload["session_id"] == "s"
                && (method == "session.transfer_window" || self.sent("session.transfer_window") > 0);
            let attaches_to_destination = method == "session.attach" && payload["session_id"] == "d";
            self.change(ws, cx, |at| {
                (of_source || attaches_to_destination) && matches!(at, At::Asked(awaited) if *awaited == method)
            });
            let mut response = json!({"type":"response", "id":rpc["id"], "seq":0});
            let answer = self.answer(&method, &payload);
            let ends = (method == "session.destroy" && answer.is_ok())
                || (self.ends_during_switch && method == "session.focus_window");
            match answer {
                Ok(value) => response["payload"] = value,
                Err(error) => response["error"] = error,
            }
            self.change(ws, cx, |at| of_source && matches!(at, At::Answered(awaited) if *awaited == method));
            let lost = (method == "session.destroy" && self.loses_destroy_reply && self.sent(&method) == 0)
                || (method == "session.transfer_window" && self.reply == "lost")
                || (attaches_to_destination && self.loses_attach_reply);
            self.calls.push((method, payload));
            if lost {
                continue;
            }
            if ends {
                self.end(ws, cx);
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
    let focus: Vec<_> = lab.calls.iter().filter(|(method, _)| method == "session.focus_window").collect();
    assert!(matches!(focus[..], [(_, tab)] if *tab == json!({"session_id":"d", "window_id":"w"})), "{focus:?}");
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
        window.simulate_next_frame(cx);
        window.simulate_next_frame(cx);
    });
    lab.settle(ws, cx);
    ws.update(cx, |ws, _, _| assert!(!ws.displayed.awaiting_view_paint())).unwrap();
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
        let of_source = lab.calls[..=at("session.destroy")].iter().filter(|(_, payload)| payload["session_id"] == "s");
        let asked: Vec<_> = of_source.map(|(method, _)| method.as_str()).collect();
        let last = ["session.list_clients", "session.list_blocks", "session.view", "session.destroy"];
        assert!(asked.ends_with(&last), "the last checks are not next to the close: {asked:?}");
        assert_follows(ws, cx, lab);
    });
}

macro_rules! cases {
    ($run:ident: $($test:ident: $case:expr;)+) => {
        $(#[::core::prelude::v1::test]
        fn $test() { $run(stringify!($test), $case); })+
    };
}

#[path = "only_tab_drag_tests.rs"]
mod drag;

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
        ws.update(cx, |ws, window, cx| {
            // The window would show "x" after losing "s", so only the follow can reach "d".
            load_sessions(ws, &["s", "x", "d"]);
            ws.command_in(Command::MoveTabToSession(false), window, cx);
        })
        .unwrap();
        lab.settle(ws, cx);
        assert_eq!(lab.sent("session.destroy"), 0);
        assert_follows(ws, cx, lab);
    });
}

#[::core::prelude::v1::test]
fn cancelling_an_unanswered_attach_does_not_retry_it_after_the_source_closes() {
    let name = "cancelling_an_unanswered_attach_does_not_retry_it_after_the_source_closes";
    lab(name, |ws, cx, lab| {
        lab.sessions.remove("x");
        lab.loses_attach_reply = true;
        lab.at = Some((At::Asked("session.attach"), |ws, _, cx| assert!(ws.escape_session_switch(cx))));
        next(ws, cx);
        lab.settle(ws, cx);
        assert!(lab.at.is_none(), "the attach never started");
        lab.assert_closed(true, name);
        assert_eq!(lab.sent("session.attach"), 1, "{:#?}", lab.calls);
        ws.update(cx, |ws, _, _| assert!(!ws.is_switching() && ws.was_destroyed())).unwrap();
    });
}

/// As if the window had been opened for the program in the only tab.
fn launch(ws: &mut Workspace) {
    ws.closes_with_session = ClosesWith::Session { id: "s".into(), block: Some(PANE.into()) };
    ws.ends = ws.closes_with_session.fresh_ends("s");
}

/// Moves the front tab and expects the source to stay open, and to still be the window's own.
fn stays(name: &str, arrange: fn(&mut Workspace, &mut Lab)) {
    lab(name, |ws, cx, lab| {
        ws.update(cx, |ws, _, _| {
            launch(ws);
            arrange(ws, lab);
        })
        .unwrap();
        next(ws, cx);
        lab.settle(ws, cx);
        assert!(lab.at.is_none(), "the change never happened: {:?}", lab.calls);
        lab.assert_closed(false, name);
        let shown = if lab.reply == "moved" { "d" } else { "s" };
        ws.update(cx, |ws, _, _| {
            assert_eq!(ws.shown_id(), shown);
            assert!(ws.closes_with("s"), "the window forgot the session it was opened for");
        })
        .unwrap();
    });
}

cases! { stays:
    keep_session_leaves_the_emptied_session: |ws, _| ws.implicit_end.update(LastTabClosing::KeepSession);
    a_detached_pane_keeps_the_emptied_session: |_, lab| lab.detached = true;
    another_clients_tab_keeps_the_session: |_, lab| lab.peer_tab = true;
    a_view_whose_tabs_are_not_a_list_keeps_the_session: |_, lab| {
        lab.at = Some((At::Answered("session.list_blocks"), |_, lab, _| lab.empty = Some(json!({}))));
    };
    a_failed_last_view_keeps_the_session: |_, lab| {
        lab.at = Some((At::Answered("session.list_blocks"), |_, lab, _| {
            lab.emptied_view = |_| Err(json!({"code":"internal", "message":"no view"}));
        }));
    };
    a_last_view_of_another_session_keeps_the_session: |_, lab| {
        lab.at = Some((At::Answered("session.list_blocks"), |_, lab, _| {
            lab.emptied_view = |mut view| {
                view["session_id"] = json!("x");
                Ok(view)
            };
        }));
    };
    a_last_view_without_a_revision_keeps_the_session: |_, lab| {
        lab.at = Some((At::Answered("session.list_blocks"), |_, lab, _| {
            lab.emptied_view = |mut view| {
                view.as_object_mut().unwrap().remove("revision");
                Ok(view)
            };
        }));
    };
    a_tab_that_returns_after_the_inventory_keeps_the_session: |_, lab| {
        lab.at = Some((At::Answered("session.list_blocks"), |_, lab, _| lab.returns()));
    };
    a_tab_that_returns_and_leaves_again_keeps_the_session: |_, lab| {
        lab.at = Some((At::Answered("session.list_blocks"), |_, lab, _| {
            lab.sessions.insert("s", (9, vec![]));
        }));
    };
    another_clients_attachment_keeps_the_session: |ws, lab| {
        let own = ws.installed_control().unwrap().client_id.clone();
        let peer = json!({"client_id":"peer", "connection_state":"disconnected"});
        lab.clients = Some(json!({"clients":[{"client_id":own}, peer]}));
    };
    a_refused_client_list_keeps_the_session: |_, lab| lab.clients = None;
    an_unclear_client_list_keeps_the_session: |_, lab| lab.clients = Some(json!({}));
    a_session_with_more_tabs_stays: |ws, lab| {
        lab.sessions.insert("s", (7, vec!["w", "other"]));
        show_test_snapshot(ws, lab.view("s"));
    };
    an_unconfirmed_only_tab_move_closes_nothing: |_, lab| lab.reply = "unclear";
    a_refused_only_tab_move_closes_nothing: |_, lab| lab.reply = "refused";
    choosing_keep_session_before_the_close_keeps_it: |_, lab| {
        lab.at = Some((At::Asked("session.list_blocks"), |ws, _, _| {
            ws.implicit_end.update(LastTabClosing::KeepSession);
        }));
    };
    choosing_keep_then_close_session_during_the_first_read_keeps_it: |_, lab| {
        lab.at = Some((At::Proof, |ws, _, _| {
            ws.implicit_end.update(LastTabClosing::KeepSession);
            ws.implicit_end.update(LastTabClosing::CloseSession);
        }));
    };
}

#[::core::prelude::v1::test]
fn a_connection_replaced_during_the_first_read_closes_nothing() {
    lab("a_connection_replaced_during_the_first_read_closes_nothing", |ws, cx, lab| {
        lab.at = Some((At::Proof, |ws, _, _| reinstall_test_control_at_accepted_epoch(ws)));
        next(ws, cx);
        lab.settle(ws, cx);
        assert!(lab.at.is_none());
        lab.assert_closed(false, "replaced");
        assert_eq!(lab.sent("session.list_blocks"), 0, "{:?}", lab.calls);
    });
}

fn closes_with_tabs_as(name: &str, tabs: Value) {
    lab(name, |ws, cx, lab| {
        lab.empty = Some(tabs);
        next(ws, cx);
        lab.settle(ws, cx);
        lab.assert_closed(true, name);
    });
}

cases! { closes_with_tabs_as:
    a_null_tab_list_is_empty: Value::Null;
    an_empty_tab_list_is_empty: json!([]);
}

#[::core::prelude::v1::test]
fn a_tab_that_returns_after_the_first_read_stops_the_close_at_the_pane_list() {
    lab("a_tab_that_returns_after_the_first_read_stops_the_close_at_the_pane_list", |ws, cx, lab| {
        lab.at = Some((At::Proof, |_, lab, _| lab.returns()));
        next(ws, cx);
        lab.settle(ws, cx);
        assert!(lab.at.is_none());
        lab.assert_closed(false, "returned");
        let of_source = lab.calls.iter().filter(|(_, payload)| payload["session_id"] == "s");
        let asked: Vec<_> = of_source.map(|(method, _)| method.as_str()).collect();
        assert!(asked.ends_with(&["session.list_clients", "session.list_blocks"]), "{asked:?}");
    });
}

/// An exit that counts as the user's, seen while its pane stayed, must not end another client's held programs.
fn assert_kept_for_the_other_client(ws: Handle, cx: &mut VisualTestContext, lab: &mut Lab) {
    lab.settle(ws, cx);
    assert_eq!(lab.sent("session.destroy"), 0, "{:?}", lab.calls);
    assert!(lab.sent("session.list_clients") > 0, "no cleanup ran: {:?}", lab.calls);
}

fn attach_peer(lab: &mut Lab) {
    lab.clients = Some(json!({"clients":[{"client_id":lab.ctl.client_id}, {"client_id":"peer"}]}));
}

#[::core::prelude::v1::test]
fn a_window_that_saw_the_exit_keeps_the_session_another_client_empties() {
    lab("a_window_that_saw_the_exit_keeps_the_session_another_client_empties", |ws, cx, lab| {
        attach_peer(lab);
        ws.update(cx, |ws, _, _| {
            launch(ws);
            ws.ends.child_exited(PANE);
            lab.sessions.insert("s", (7, vec![]));
            lab.sessions.insert("d", (11, vec!["d1", "w"]));
            ws.on_view(lab.view("s"));
        })
        .unwrap();
        assert_kept_for_the_other_client(ws, cx, lab);
    });
}

#[::core::prelude::v1::test]
fn an_exit_typed_after_the_move_was_queued_keeps_the_session() {
    lab("an_exit_typed_after_the_move_was_queued_keeps_the_session", |ws, cx, lab| {
        attach_peer(lab);
        // An unconfirmed move starts no cleanup of its own.
        lab.reply = "unclear";
        lab.at = Some((At::Answered("session.transfer_window"), |ws, lab, _| {
            ws.on_view(lab.view("s"));
            assert!(ws.tab_transfer_pending() && ws.shows_empty_session());
        }));
        next(ws, cx);
        ws.update(cx, |ws, _, _| {
            ws.ends.typed(PANE, Instant::now());
            ws.ends.child_exited(PANE);
        })
        .unwrap();
        lab.settle(ws, cx);
        assert_eq!(lab.sent("session.list_clients"), 0, "no exit cleanup should run");
        lab.assert_closed(false, "unclear");
        assert!(lab.at.is_none());
    });
}

fn retained_exit(name: &str, (reply, early): (&'static str, bool)) {
    lab(name, |ws, cx, lab| {
        lab.reply = reply;
        ws.update(cx, |ws, _, _| {
            launch(ws);
            ws.ends.child_exited(PANE);
        })
        .unwrap();
        if early {
            lab.at = Some((At::Answered("session.transfer_window"), |ws, lab, _| {
                if lab.reply == "refused" {
                    lab.sessions.insert("s", (7, vec![]));
                }
                ws.on_view(lab.view("s"));
                assert!(ws.tab_transfer_pending() && ws.shows_empty_session());
            }));
        }
        let moved = reply == "moved";
        if moved {
            ws.update(cx, |ws, _, cx| drop_on_destination(ws, cx)).unwrap();
        } else {
            next(ws, cx);
        }
        lab.settle(ws, cx);
        lab.assert_closed(moved, name);
        assert_eq!(lab.sent("session.list_clients"), usize::from(moved), "only the confirmed move can clean up");
        ws.update(cx, |ws, _, _| {
            assert_eq!(ws.shown_id(), if moved { "d" } else { "s" });
            if moved {
                assert_eq!(ws.main_tab_id(), Some("w"));
            }
        })
        .expect("the launch window must survive the transfer");
        if reply == "refused" {
            // The pane returns, then its removal can use the original exit credit.
            lab.refuses_destroy = true;
            ws.update(cx, |ws, _, _| {
                lab.sessions.insert("s", (8, vec!["w"]));
                ws.on_view(lab.view("s"));
                lab.sessions.insert("s", (9, vec![]));
                ws.on_view(lab.view("s"));
            })
            .unwrap();
            lab.settle(ws, cx);
            assert_eq!(lab.sent("session.destroy"), 1, "the refused move lost the exit credit");
            ws.update(cx, |ws, _, _| assert!(ws.closes_with("s"))).unwrap();
        }
    });
}

cases! { retained_exit:
    a_confirmed_move_with_a_retained_exit_only_runs_move_cleanup: ("moved", true);
    a_lost_move_reply_with_a_retained_exit_closes_nothing: ("lost", true);
    a_refused_move_with_a_retained_exit_closes_nothing_during_the_move: ("refused", true);
    an_empty_readback_after_a_lost_move_reply_closes_nothing: ("lost", false);
}

/// Moves the launched tab, but keeps showing the session it leaves.
fn launched_stays_behind(ws: Handle, cx: &mut VisualTestContext, lab: &mut Lab) {
    let own = ws.update(cx, |ws, _, _| {
        launch(ws);
        ws.installed_control().unwrap().client_id.clone()
    });
    lab.clients = Some(json!({"clients":[{"client_id":own.unwrap()}]}));
    next(ws, cx);
    // Navigating away cancels the follow.
    ws.update(cx, |ws, _, _| ws.choose_switch_target()).unwrap();
    lab.settle(ws, cx);
}

#[::core::prelude::v1::test]
fn a_window_launched_for_the_session_outlives_it() {
    lab("a_window_launched_for_the_session_outlives_it", |ws, cx, lab| {
        launched_stays_behind(ws, cx, lab);
        lab.assert_closed(true, "launched");
        ws.update(cx, |ws, _, _| assert_eq!(ws.shown_id(), "d"))
            .expect("the window closed with the session its program left");
    });
}

#[::core::prelude::v1::test]
fn a_launched_window_outlives_its_session_after_a_refused_close() {
    lab("a_launched_window_outlives_its_session_after_a_refused_close", |ws, cx, lab| {
        lab.refuses_destroy = true;
        launched_stays_behind(ws, cx, lab);
        assert_eq!(lab.sent("session.destroy"), 1);
        ws.update(cx, |ws, _, _| assert_eq!(ws.shown_id(), "s")).unwrap();
        lab.end(ws, cx);
        lab.settle(ws, cx);
        ws.update(cx, |ws, _, _| assert_eq!(ws.shown_id(), "d")).expect("the window closed with the session");
    });
}

#[::core::prelude::v1::test]
fn a_drag_that_loses_its_sibling_during_the_move_closes_the_empty_session() {
    lab("a_drag_that_loses_its_sibling_during_the_move_closes_the_empty_session", |ws, cx, lab| {
        lab.loses_sibling = true;
        lab.sessions.insert("s", (6, vec!["w", "other"]));
        ws.update(cx, |ws, _, cx| {
            launch(ws);
            show_test_snapshot(ws, {
                lab.sessions.get_mut("s").unwrap().0 = 7;
                lab.view("s")
            });
            drop_on_destination(ws, cx);
        })
        .unwrap();
        lab.settle(ws, cx);
        lab.assert_closed(true, "drag");
        assert_follows(ws, cx, lab);
    });
}

fn hold_undo(ws: Handle, cx: &mut VisualTestContext, lab: &Lab) -> Attachments {
    let attachments = ws.update(cx, |ws, _, _| ws.attachments.clone().unwrap()).unwrap();
    lab.rt.block_on(async {
        let mut held = attachments.begin(lab.ctl.connection()).await.unwrap();
        let closed = (Ok(json!({"revision":6})), None);
        held.finish_close("session.close_window", "s", Duration::from_secs(61), closed).await.unwrap();
    });
    attachments
}

fn expire(attachments: Attachments, ws: Handle, cx: &mut VisualTestContext, lab: &mut Lab) {
    let connection = lab.ctl.connection();
    lab.rt.spawn(async move { attachments.begin(connection).await.unwrap().clear_history().await });
    lab.settle(ws, cx);
}

#[::core::prelude::v1::test]
fn an_undo_close_hold_delays_the_close() {
    lab("an_undo_close_hold_delays_the_close", |ws, cx, lab| {
        let attachments = hold_undo(ws, cx, lab);
        next(ws, cx);
        lab.settle(ws, cx);
        lab.assert_closed(false, "held");
        ws.update(cx, |ws, _, _| assert_eq!(ws.shown_id(), "d")).unwrap();
        expire(attachments, ws, cx, lab);
        lab.assert_closed(true, "expired");
    });
}

#[::core::prelude::v1::test]
fn a_late_older_read_does_not_replace_a_newer_held_close() {
    lab("a_late_older_read_does_not_replace_a_newer_held_close", |ws, cx, lab| {
        let attachments = hold_undo(ws, cx, lab);
        // The tab went back and left again before the first read's result arrived.
        lab.at = Some((At::Proof, |ws, lab, cx| {
            lab.sessions.insert("s", (9, vec![]));
            let stamp = Stamp { incarnation: ws.incarnation(), connection: lab.ctl.connection() };
            let permit = ws.implicit_end.clone();
            ws.on_msg(Msg::MoveEmptied { stamp, session: "s".into(), revision: 9, permit }, cx);
        }));
        next(ws, cx);
        lab.settle(ws, cx);
        assert!(lab.at.is_none());
        lab.assert_closed(false, "held");
        expire(attachments, ws, cx, lab);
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
            assert_eq!(drop, Ok(&scope));
        })
        .unwrap();
        lab.settle(ws, cx);
        assert_eq!(lab.sent("session.transfer_window"), 0);
    });
}
