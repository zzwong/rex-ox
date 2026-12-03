//! OSC 52 writes belong to the pane the user is looking at and must not replace a newer copy.

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use rex_core::{
    clipboard::{Chunk, Write},
    server::canonical_address,
    view::SessionView,
};
use serde_json::Value;

use super::Workspace;

const BLOCKED_NOTICE_INTERVAL: Duration = Duration::from_secs(10);
const CLIPBOARD_HISTORY: usize = 1024;

#[derive(PartialEq, Eq, Hash)]
enum Origin {
    Host(String),
    Endpoint(String),
}

type SessionKey = (Origin, String);
type PaneKey = (SessionKey, String);

#[derive(Default)]
struct ClipboardState {
    blocked_until: HashMap<PaneKey, Instant>,
    accepted: HashMap<SessionKey, VecDeque<(String, u64)>>,
    next_copy: u64,
    last_written: u64,
}

impl Global for ClipboardState {}

impl ClipboardState {
    fn should_toast(&mut self, pane: PaneKey, now: Instant) -> bool {
        claim(&mut self.blocked_until, pane, now, BLOCKED_NOTICE_INTERVAL)
    }

    fn begin_copy(&mut self, (session, block): PaneKey, id: Option<u64>) -> Option<u64> {
        if let Some(id) = id {
            // An inline event can still be queued in another window after Rex drops its text.
            let history = self.accepted.entry(session).or_default();
            let event = (block, id);
            if history.contains(&event) {
                return None;
            }
            if history.len() == CLIPBOARD_HISTORY {
                history.pop_front();
            }
            history.push_back(event);
        }
        Some(self.reserve_copy())
    }

    fn reserve_copy(&mut self) -> u64 {
        self.next_copy += 1;
        self.next_copy
    }
}

pub(crate) fn write_explicit_clipboard(text: String, cx: &mut App) {
    // Copy actions in any window supersede terminal reads already in flight.
    let state = cx.default_global::<ClipboardState>();
    state.last_written = state.reserve_copy();
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

fn claim<K: Eq + std::hash::Hash>(claims: &mut HashMap<K, Instant>, key: K, now: Instant, ttl: Duration) -> bool {
    claims.retain(|_, until| *until > now);
    if let std::collections::hash_map::Entry::Vacant(entry) = claims.entry(key) {
        entry.insert(now + ttl);
        true
    } else {
        false
    }
}

struct ReadSource {
    origin: EntityId,
    session: String,
    block: String,
    control_incarnation: u64,
    connection: u64,
    copy: u64,
}

impl Workspace {
    fn clipboard_pane(&self, block: &str) -> PaneKey {
        // The same pane may be reached through different server addresses.
        let host = SessionView::of(&self.view)
            .block(block)
            .and_then(|block| block.raw()["host_id"].as_str())
            .filter(|host| !host.is_empty());
        let origin =
            host.map_or_else(|| Origin::Endpoint(canonical_address(&self.server)), |host| Origin::Host(host.into()));
        ((origin, self.session_id.clone()), block.to_owned())
    }

    fn accept_clipboard_write(&mut self, block: &str, window: &Window, cx: &mut Context<Self>) -> bool {
        // A native chooser takes activation; an unanswered request need not have a window.
        if !window.is_window_active()
            || !cx.active_window().is_some_and(|active| active.window_id() == self.window_handle.window_id())
        {
            return false;
        }
        let dialog_open = window.has_active_prompt()
            || self.palette.is_some()
            || self.ssh_ask.is_some()
            || self.has_waiting_question()
            || self.pending_terminal_link.is_some()
            || self.rename.is_some();
        if !dialog_open && self.chosen_pane() == Some(block) && !self.shown_destroyed && !self.closed.contains(block) {
            return true;
        }
        let now = cx.background_executor().now();
        if cx.default_global::<ClipboardState>().should_toast(self.clipboard_pane(block), now) {
            self.toast("Blocked a clipboard write from a background pane", false);
            cx.notify();
        }
        false
    }

    fn write_osc_clipboard(&mut self, copy: u64, text: String, cx: &mut Context<Self>) {
        cx.default_global::<ClipboardState>().last_written = copy;
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast("Copied from the terminal", false);
        cx.notify();
    }

    fn accept_clipboard_read(&mut self, source: &ReadSource, window: &Window, cx: &mut Context<Self>) -> bool {
        cx.entity_id() == source.origin
            && self.session_id == source.session
            && self.control_incarnation == source.control_incarnation
            && self.current_control(source.connection)
            // A slow read must not undo a later clipboard write.
            && cx.global::<ClipboardState>().last_written < source.copy
            && self.accept_clipboard_write(&source.block, window, cx)
    }

    pub(super) fn on_clipboard_written(&mut self, ev: &Value, window: &Window, cx: &mut Context<Self>) {
        let Some(block) = ev["block_id"].as_str() else { return };
        let fields = &ev["payload"];
        let Some(write) = Write::parse(fields) else { return };
        if !self.accept_clipboard_write(block, window, cx) {
            return;
        }
        // Windows can receive the same event on different turns of the UI loop,
        // with focus moving between deliveries.
        let id = fields["id"].as_u64();
        let Some(copy) = cx.default_global::<ClipboardState>().begin_copy(self.clipboard_pane(block), id) else {
            return;
        };
        let mut read = match write {
            Write::Inline(text) => {
                self.write_osc_clipboard(copy, text.to_owned(), cx);
                return;
            }
            Write::Read(read) => read,
        };

        // Check again at each request and before writing: focus can move while we wait.
        let Some(handle) = window.window_handle().downcast::<Self>() else { return };
        let source = ReadSource {
            origin: cx.entity_id(),
            session: self.session_id.clone(),
            block: block.to_owned(),
            control_incarnation: self.control_incarnation,
            connection: self.control_connection,
            copy,
        };
        cx.spawn(async move |_, cx| {
            let text = loop {
                let Ok(Some(reply)) = handle.update(cx, |ws, window, cx| {
                    if !ws.accept_clipboard_read(&source, window, cx) {
                        return None;
                    }
                    let request = ws.ctl.as_ref()?.request_on_connection(
                        source.connection,
                        "block.method",
                        read.request(&source.session, &source.block),
                    );
                    Some(ws.rt.spawn(request))
                }) else {
                    return;
                };
                let Ok(Ok(r)) = reply.await else { return };
                match read.append(&r) {
                    Some(Chunk::More(next)) => read = next,
                    Some(Chunk::Complete(text)) => break text,
                    None => return,
                }
            };
            let _ = handle.update(cx, |ws, window, cx| {
                if ws.accept_clipboard_read(&source, window, cx) {
                    ws.write_osc_clipboard(source.copy, text, cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use futures::{SinkExt, StreamExt};
    use rex_core::control::{Control, Event};
    use serde_json::json;
    use tokio::{runtime::Runtime, sync::mpsc};
    use tokio_tungstenite::tungstenite::Message;

    use super::*;
    use crate::{
        palette::Mode,
        workspace::{
            Command, Link,
            tests::{
                TestPeer, open_test_workspace, test_control_peer, with_test_clipboard_workspace,
                with_test_workspace_using,
            },
        },
    };

    struct Peer {
        rt: Runtime,
        socket: TestPeer,
        events: mpsc::UnboundedReceiver<Event>,
        ctl: Control,
    }

    impl Peer {
        fn new() -> Self {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, events, socket) = rt.block_on(test_control_peer());
            Self { rt, socket, events, ctl }
        }

        fn install(&self, ws: &mut Workspace) {
            ws.rt = self.rt.handle().clone();
            ws.control_incarnation = 1;
            ws.control_connection = self.ctl.connection();
            ws.ctl = Some(self.ctl.clone());
        }

        fn request(&mut self, method: &str) -> Value {
            let message =
                self.rt.block_on(async { tokio::time::timeout(Duration::from_secs(2), self.socket.next()).await });
            let message = message.unwrap_or_else(|_| panic!("missing {method} request")).unwrap().unwrap();
            let value: Value = serde_json::from_str(message.into_text().unwrap().as_str()).unwrap();
            assert_eq!(value["method"], method, "{value}");
            value
        }

        fn send_event(&mut self, event: Value) -> Event {
            let wire = json!({"type": "event", "seq": 1, "payload": event});
            self.rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(2), async {
                    self.socket.send(Message::text(wire.to_string())).await.unwrap();
                    match self.events.recv().await.unwrap() {
                        event @ Event::Server { .. } => event,
                        _ => panic!("expected a server event"),
                    }
                })
                .await
                .unwrap()
            })
        }

        fn reply(&mut self, request: &Value, mut wire: Value) {
            wire["type"] = json!("response");
            wire["id"] = request["id"].clone();
            self.rt.block_on(self.socket.send(Message::text(wire.to_string()))).unwrap();
            // Receive an event after the reply so the app can drain its ready read task.
            self.send_event(json!({"type": "fixture_barrier"}));
            self.rt.block_on(tokio::task::yield_now());
        }

        fn expect_quiet(&mut self) {
            assert!(self.rt.block_on(async {
                tokio::time::timeout(Duration::from_millis(50), self.socket.next()).await.is_err()
            }));
        }
    }

    fn open_fixture(handle: WindowHandle<Workspace>, cx: &mut App) -> Entity<Workspace> {
        assert_eq!(handle.is_active(cx), Some(true));
        let workspace = handle.entity(cx).unwrap();
        workspace.update(cx, |ws, _| {
            ws.session_id = "shown".into();
            // Clipboard events use control; this fixture doesn't open terminal data streams.
            ws.view = json!({"active_window_id": "front", "windows": [
                {"window_id": "front", "focused_block_id": "focused", "layers": [
                    {"blocks": [
                        {"block_id": "focused", "host_id": "fixture-host", "owner": "fixture", "flavor": "fixture.clipboard"},
                        {"block_id": "unfocused", "owner": "fixture", "flavor": "fixture.clipboard"}
                    ]}
                ]},
                {"window_id": "other", "focused_block_id": "other-pane", "layers": [
                    {"blocks": [{"block_id": "other-pane", "owner": "fixture", "flavor": "fixture.clipboard"}]}
                ]}
            ]});
        });
        workspace
    }

    fn deliver(handle: WindowHandle<Workspace>, session: &str, block: &str, text: &str, cx: &mut App) {
        deliver_payload(handle, session, block, json!({"text": text}), cx);
    }

    fn deliver_payload(handle: WindowHandle<Workspace>, session: &str, block: &str, payload: Value, cx: &mut App) {
        handle
            .update(cx, |ws, window, cx| ws.on_server_event(1, &clipboard_event(session, block, payload), window, cx))
            .unwrap();
    }

    fn session_event(session: &str, kind: &str, payload: Value) -> Value {
        json!({"type": "session_event", "payload": {
            "session_id": session, "event": {"type": kind, "payload": payload}
        }})
    }

    fn clipboard_event(session: &str, block: &str, payload: Value) -> Value {
        session_event(
            session,
            "block_event",
            json!({"name": "clipboard_written", "block_id": block, "payload": payload}),
        )
    }

    fn clipboard(cx: &App) -> String {
        cx.read_from_clipboard().and_then(|item| item.text()).unwrap()
    }

    fn take_toast(workspace: &Entity<Workspace>, cx: &mut App) -> Option<String> {
        workspace.update(cx, |ws, _| ws.toast.take().map(|toast| toast.text.to_string()))
    }

    #[::core::prelude::v1::test]
    fn the_event_pump_copies_only_from_the_focused_pane() {
        with_test_clipboard_workspace(
            module_path!(),
            "the_event_pump_copies_only_from_the_focused_pane",
            |handle, app| {
                let mut peer = Peer::new();
                let (tx, rx) = mpsc::unbounded_channel();
                let workspace = app.update(|cx| {
                    let workspace = open_fixture(handle, cx);
                    workspace.update(cx, |ws, cx| {
                        peer.install(ws);
                        ws.pump_events(rx, cx);
                    });
                    cx.write_to_clipboard(ClipboardItem::new_string("seed".into()));
                    workspace
                });
                let connection = peer.ctl.connection();
                let emit = |seq, block, text, app: &mut TestApp| {
                    assert!(
                        tx.send(Event::Server {
                            connection,
                            seq,
                            event: clipboard_event("shown", block, json!({"id": seq, "text": text})),
                            received_at: Instant::now(),
                        })
                        .is_ok()
                    );
                    app.run_until_parked();
                };
                emit(1, "focused", "focused copy", app);
                assert_eq!(app.read(clipboard), "focused copy");
                assert_eq!(app.update(|cx| take_toast(&workspace, cx)).as_deref(), Some("Copied from the terminal"));

                emit(2, "unfocused", "background copy", app);
                assert_eq!(app.read(clipboard), "focused copy");
                assert_eq!(
                    app.update(|cx| take_toast(&workspace, cx)).as_deref(),
                    Some("Blocked a clipboard write from a background pane")
                );
                emit(3, "unfocused", "another background copy", app);
                assert_eq!(app.read(clipboard), "focused copy");
                assert_eq!(app.update(|cx| take_toast(&workspace, cx)), None);

                app.update(|cx| workspace.update(cx, |ws, cx| ws.focus_pane("unfocused", cx)));
                assert_eq!(peer.request("session.focus_block")["payload"]["block_id"], "unfocused");
                emit(4, "unfocused", "refocused copy", app);
                assert_eq!(app.read(clipboard), "refocused copy");
            },
        );
    }

    #[::core::prelude::v1::test]
    fn only_the_front_tabs_focused_pane_copies() {
        with_test_workspace_using(module_path!(), "only_the_front_tabs_focused_pane_copies", true, |handle, cx| {
            let workspace = open_fixture(handle, cx);
            deliver(handle, "shown", "focused", "copied", cx);
            assert_eq!(clipboard(cx), "copied");
            assert_eq!(take_toast(&workspace, cx).as_deref(), Some("Copied from the terminal"));

            for block in ["unfocused", "other-pane"] {
                deliver(handle, "shown", block, "not copied", cx);
                assert_eq!(clipboard(cx), "copied");
                assert_eq!(
                    take_toast(&workspace, cx).as_deref(),
                    Some("Blocked a clipboard write from a background pane")
                );
                deliver(handle, "shown", block, "still not copied", cx);
                assert_eq!(clipboard(cx), "copied");
                assert_eq!(take_toast(&workspace, cx), None);
            }

            deliver(handle, "not shown", "focused", "not copied", cx);
            assert_eq!(clipboard(cx), "copied");
            assert_eq!(take_toast(&workspace, cx), None);
        });
    }

    #[::core::prelude::v1::test]
    fn inactive_window_does_not_copy_or_start_a_cooldown() {
        with_test_workspace_using(
            module_path!(),
            "inactive_window_does_not_copy_or_start_a_cooldown",
            true,
            |handle, cx| {
                let workspace = open_fixture(handle, cx);
                let other = cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView)).unwrap();
                other.update(cx, |_, window, _| window.activate_window()).unwrap();
                assert_eq!(cx.active_window(), Some(other.into()));
                cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));

                deliver(handle, "shown", "focused", "not copied", cx);
                deliver(handle, "shown", "unfocused", "not copied", cx);
                assert_eq!(clipboard(cx), "unchanged");
                assert_eq!(take_toast(&workspace, cx), None);
                assert!(cx.try_global::<ClipboardState>().is_none());
            },
        );
    }

    #[::core::prelude::v1::test]
    fn palette_and_dialogs_block_the_focused_pane() {
        with_test_workspace_using(module_path!(), "palette_and_dialogs_block_the_focused_pane", true, |handle, cx| {
            let workspace = open_fixture(handle, cx);
            cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
            let assert_blocked = |cx: &mut App| {
                deliver(handle, "shown", "focused", "not copied", cx);
                assert_eq!(clipboard(cx), "unchanged");
            };

            handle.update(cx, |ws, window, cx| ws.open_palette(Mode::Commands, window, cx)).unwrap();
            assert_blocked(cx);
            assert_eq!(take_toast(&workspace, cx).as_deref(), Some("Blocked a clipboard write from a background pane"));
            handle.update(cx, |ws, window, cx| ws.close_palette(window, cx)).unwrap();

            handle
                .update(cx, |ws, window, cx| {
                    ws.start_rename(crate::rename::Target::Pane("focused".into()), window, cx);
                })
                .unwrap();
            assert_blocked(cx);
            handle.update(cx, |ws, window, cx| ws.finish_rename(false, window, cx)).unwrap();

            let peer = Peer::new();
            handle
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    ws.link = Link::Up;
                    ws.note_pane_key();
                    ws.prompt_requested(
                        ws.control_connection,
                        &json!({"call_id": "fixture", "prompt": {"kind": "input"}}),
                        Instant::now(),
                        window,
                        cx,
                    );
                    assert!(ws.has_waiting_question());
                })
                .unwrap();
            assert_blocked(cx);
            workspace.update(cx, |ws, cx| ws.prompt_ended(ws.control_connection, &json!({"call_id":"fixture"}), cx));

            deliver(handle, "shown", "focused", "copied", cx);
            assert_eq!(clipboard(cx), "copied");

            let _answer = handle
                .update(cx, |_, window, cx| {
                    cx.set_prompt_builder(fallback_prompt_renderer);
                    let answer = window.prompt(PromptLevel::Warning, "Fixture", None, &["Cancel"], cx);
                    cx.reset_prompt_builder();
                    answer
                })
                .unwrap();
            deliver(handle, "shown", "focused", "not copied", cx);
            assert_eq!(clipboard(cx), "copied");
        });
    }

    #[::core::prelude::v1::test]
    fn a_click_transfers_clipboard_focus_before_the_view_arrives() {
        with_test_workspace_using(
            module_path!(),
            "a_click_transfers_clipboard_focus_before_the_view_arrives",
            true,
            |handle, cx| {
                let workspace = open_fixture(handle, cx);
                let mut peer = Peer::new();
                deliver(handle, "shown", "focused", "original copy", cx);
                workspace.update(cx, |ws, cx| {
                    peer.install(ws);
                    ws.focus_pane("unfocused", cx);
                    ws.on_view(ws.view.clone());
                });
                let focus = peer.request("session.focus_block");
                assert_eq!(focus["payload"]["block_id"], "unfocused");
                peer.reply(&focus, json!({"payload": {"revision": 1}}));
                handle
                    .update(cx, |ws, window, cx| {
                        ws.on_server_event(
                            1,
                            &session_event("shown", "session_view_changed", json!({"revision": 1})),
                            window,
                            cx,
                        );
                    })
                    .unwrap();
                deliver(handle, "shown", "unfocused", "copied before view", cx);
                deliver(handle, "shown", "focused", "old pane", cx);
                assert_eq!(clipboard(cx), "copied before view");
                peer.request("session.view");

                workspace.update(cx, |ws, cx| ws.focus_pane("focused", cx));
                let focus = peer.request("session.focus_block");
                assert_eq!(focus["payload"]["block_id"], "focused");
                workspace.update(cx, |ws, _| {
                    let mut view = ws.view.clone();
                    view["revision"] = json!(1);
                    view["windows"][0]["focused_block_id"] = json!("unfocused");
                    ws.on_view(view);
                });
                deliver(handle, "shown", "focused", "clicked back", cx);
                deliver(handle, "shown", "unfocused", "late view's pane", cx);
                assert_eq!(clipboard(cx), "clicked back");

                peer.reply(&focus, json!({"payload": {"revision": 2}}));
                workspace.update(cx, |ws, _| {
                    let mut view = ws.view.clone();
                    view["revision"] = json!(3);
                    ws.on_view(view);
                });
                deliver(handle, "shown", "unfocused", "copied after replacement view", cx);
                assert_eq!(clipboard(cx), "copied after replacement view");

                workspace.update(cx, |ws, cx| ws.focus_pane("focused", cx));
                let refused = peer.request("session.focus_block");
                peer.reply(&refused, json!({"error": {"code": "not_found", "message": "fixture refusal"}}));
                deliver(handle, "shown", "focused", "refused pane", cx);
                assert_eq!(clipboard(cx), "copied after replacement view");
                deliver(handle, "shown", "unfocused", "copied after refusal", cx);
                assert_eq!(clipboard(cx), "copied after refusal");
            },
        );
    }

    #[::core::prelude::v1::test]
    fn renaming_another_tab_does_not_wait_for_the_view_to_copy() {
        with_test_workspace_using(
            module_path!(),
            "renaming_another_tab_does_not_wait_for_the_view_to_copy",
            true,
            |handle, cx| {
                open_fixture(handle, cx);
                let mut peer = Peer::new();
                deliver(handle, "shown", "focused", "original copy", cx);
                handle
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.on_server_event(
                            1,
                            &session_event(
                                "shown",
                                "window_label_changed",
                                json!({"window_id": "other", "label": "Renamed"}),
                            ),
                            window,
                            cx,
                        );
                        ws.on_server_event(
                            2,
                            &session_event("shown", "session_view_changed", json!({"revision": 1})),
                            window,
                            cx,
                        );
                    })
                    .unwrap();
                let refresh = peer.request("session.view");
                deliver(handle, "shown", "focused", "copied with refresh outstanding", cx);
                assert_eq!(clipboard(cx), "copied with refresh outstanding");
                peer.reply(&refresh, json!({"error": {"code": "error", "message": "fixture read failure"}}));
                deliver(handle, "shown", "focused", "copied after refresh failed", cx);
                assert_eq!(clipboard(cx), "copied after refresh failed");
            },
        );
    }

    #[::core::prelude::v1::test]
    fn an_unanswered_insert_file_does_not_block_the_reactivated_window() {
        with_test_clipboard_workspace(
            module_path!(),
            "an_unanswered_insert_file_does_not_block_the_reactivated_window",
            |handle, app| {
                let workspace = app.update(|cx| open_fixture(handle, cx));
                let peer = Peer::new();
                app.update(|cx| {
                    workspace.update(cx, |ws, cx| {
                        peer.install(ws);
                        ws.insert_file(cx);
                    })
                });
                // The test platform leaves the chooser unanswered.
                app.update(|cx| {
                    let chooser = cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView)).unwrap();
                    chooser.update(cx, |_, window, _| window.activate_window()).unwrap();
                    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
                    deliver(handle, "shown", "focused", "blocked while inactive", cx);
                    assert_eq!(clipboard(cx), "unchanged");
                });
                app.update(|cx| handle.update(cx, |_, window, _| window.activate_window()).unwrap());
                app.update(|cx| {
                    deliver(handle, "shown", "focused", "copied after reactivation", cx);
                    assert_eq!(clipboard(cx), "copied after reactivation");
                });
            },
        );
    }

    fn deliver_large(peer: &mut Peer, tx: &mpsc::UnboundedSender<Event>, app: &mut TestApp, id: u64, block: &str) {
        let event = peer.send_event(clipboard_event("shown", block, json!({"id": id, "bytes": 8})));
        assert!(tx.send(event).is_ok());
        app.run_until_parked();
    }

    fn expect_read(peer: &mut Peer, id: u64, offset: usize) -> Value {
        let request = peer.request("block.method");
        assert_eq!(
            request["payload"],
            json!({"session_id": "shown", "block_id": "focused", "method": "clipboard_read", "args": {"id": id, "offset": offset}})
        );
        request
    }

    #[::core::prelude::v1::test]
    fn a_bytes_only_event_reads_all_chunks_before_copying() {
        with_test_clipboard_workspace(
            module_path!(),
            "a_bytes_only_event_reads_all_chunks_before_copying",
            |handle, app| {
                let mut peer = Peer::new();
                let (tx, rx) = mpsc::unbounded_channel();
                let workspace = app.update(|cx| {
                    let workspace = open_fixture(handle, cx);
                    workspace.update(cx, |ws, cx| {
                        peer.install(ws);
                        ws.pump_events(rx, cx);
                    });
                    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
                    workspace
                });
                deliver_large(&mut peer, &tx, app, 2, "unfocused");
                assert_eq!(app.read(clipboard), "unchanged");
                peer.expect_quiet();
                deliver_large(&mut peer, &tx, app, 3, "focused");
                let first = expect_read(&mut peer, 3, 0);
                app.update(|cx| {
                    workspace.update(cx, |ws, cx| {
                        ws.settings.copy_on_select = false;
                        ws.copy_released_selection("focused", "primary only".into(), point(px(0.), px(0.)), cx);
                    });
                    assert_eq!(clipboard(cx), "unchanged");
                });
                peer.reply(&first, json!({"payload": {"data": "é!", "eof": false}}));
                app.run_until_parked();
                assert_eq!(app.read(clipboard), "unchanged");
                let second = expect_read(&mut peer, 3, 3);
                peer.reply(&second, json!({"payload": {"data": " okay", "eof": true}}));
                app.run_until_parked();
                assert_eq!(app.read(clipboard), "é! okay");
                peer.expect_quiet();

                let mut expected = "é! okay";
                for (id, changed) in
                    ["session", "incarnation", "connection", "newer copy", "focus", "root"].into_iter().enumerate()
                {
                    let id = id as u64 + 4;
                    deliver_large(&mut peer, &tx, app, id, "focused");
                    let request = expect_read(&mut peer, id, 0);
                    app.update(|cx| match changed {
                        "session" => workspace.update(cx, |ws, _| ws.session_id = "not shown".into()),
                        "incarnation" => workspace.update(cx, |ws, _| ws.control_incarnation += 1),
                        "connection" => workspace.update(cx, |ws, _| ws.control_connection += 1),
                        "newer copy" => {
                            deliver(handle, "shown", "focused", "newer copy", cx);
                            expected = "newer copy";
                        }
                        "focus" => workspace.update(cx, |ws, _| {
                            ws.view["windows"][0]["focused_block_id"] = json!("unfocused");
                        }),
                        "root" => {
                            let view = workspace.read(cx).view.clone();
                            let replacement = handle
                                .update(cx, |_, window, cx| {
                                    window.replace_root(cx, |window, cx| {
                                        let server = "activity-test".to_owned();
                                        let mut ws = Workspace::build_base(
                                            peer.rt.handle().clone(),
                                            server.clone(),
                                            server,
                                            Default::default(),
                                            false,
                                            false,
                                            window,
                                            cx,
                                        );
                                        peer.install(&mut ws);
                                        ws.session_id = "shown".into();
                                        ws.view = view;
                                        ws
                                    })
                                })
                                .unwrap();
                            assert_ne!(replacement.entity_id(), workspace.entity_id());
                        }
                        _ => unreachable!(),
                    });
                    let eof = changed != "focus";
                    let data = if eof { "latecopy" } else { "late" };
                    peer.reply(&request, json!({"payload": {"data": data, "eof": eof}}));
                    app.run_until_parked();
                    if !eof {
                        peer.expect_quiet();
                    }
                    assert_eq!(app.read(clipboard), expected, "{changed}");
                    app.update(|cx| {
                        workspace.update(cx, |ws, _| {
                            ws.session_id = "shown".into();
                            peer.install(ws);
                            ws.view["windows"][0]["focused_block_id"] = json!("focused");
                        })
                    });
                }
            },
        );
    }

    // None means the action should leave the clipboard and pending read alone.
    pub(crate) fn with_pending_clipboard_read(
        module: &str,
        name: &str,
        action: impl FnOnce(WindowHandle<Workspace>, &mut App) -> Option<String> + 'static,
    ) {
        with_test_clipboard_workspace(module, name, move |handle, app| {
            let mut peer = Peer::new();
            let (tx, rx) = mpsc::unbounded_channel();
            app.update(|cx| {
                open_fixture(handle, cx).update(cx, |ws, cx| {
                    peer.install(ws);
                    ws.pump_events(rx, cx);
                });
                cx.write_to_clipboard(ClipboardItem::new_string("seed".into()));
            });
            deliver_large(&mut peer, &tx, app, 1, "focused");
            let first = expect_read(&mut peer, 1, 0);
            peer.reply(&first, json!({"payload": {"data": "old ", "eof": false}}));
            app.run_until_parked();
            let last = expect_read(&mut peer, 1, 4);

            let copied = app.update(|cx| action(handle, cx));
            assert_eq!(app.read(clipboard), copied.as_deref().unwrap_or("seed"));
            // Restore focus before release so activation cannot mask a missing fence.
            app.update(|cx| handle.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.run_until_parked();
            app.update(|cx| {
                assert_eq!(cx.active_window(), Some(handle.into()));
                assert_eq!(handle.is_active(cx), Some(true));
            });
            peer.reply(&last, json!({"payload": {"data": "copy", "eof": true}}));
            app.run_until_parked();
            assert_eq!(app.read(clipboard), copied.as_deref().unwrap_or("old copy"));
        });
    }

    fn an_explicit_copy_wins(name: &str, copy: impl FnOnce(WindowHandle<Workspace>, &mut App) -> String + 'static) {
        with_pending_clipboard_read(module_path!(), name, move |handle, cx| Some(copy(handle, cx)));
    }

    fn copy_version_info(handle: WindowHandle<Workspace>, cx: &mut App) -> String {
        handle
            .update(cx, |ws, window, cx| {
                let report = ws.report(window).version_info();
                ws.command_in(Command::CopyVersionInfo, window, cx);
                report
            })
            .unwrap()
    }

    #[::core::prelude::v1::test]
    fn clipboard_copy_version_info_wins_over_a_pending_read() {
        an_explicit_copy_wins("clipboard_copy_version_info_wins_over_a_pending_read", copy_version_info);
    }

    #[::core::prelude::v1::test]
    fn clipboard_copy_from_another_window_wins_over_a_pending_read() {
        an_explicit_copy_wins("clipboard_copy_from_another_window_wins_over_a_pending_read", |handle, cx| {
            let rt = handle.read(cx).unwrap().rt.clone();
            let other = open_test_workspace(&rt, cx);
            other.update(cx, |_, window, _| window.activate_window()).unwrap();
            assert_eq!(cx.active_window(), Some(other.into()));
            copy_version_info(other, cx)
        });
    }

    #[::core::prelude::v1::test]
    fn clipboard_copy_selection_wins_over_a_pending_read() {
        an_explicit_copy_wins("clipboard_copy_selection_wins_over_a_pending_read", |handle, cx| {
            handle
                .update(cx, |ws, window, cx| {
                    let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options::default()).unwrap();
                    terminal.vt_write(b"selected text");
                    let mut pane = rex_core::pane::Pane::for_terminal(terminal).unwrap();
                    assert!(pane.select_all());
                    let text = pane.selection_text().unwrap();
                    assert!(text.contains("selected text"));
                    ws.terms.insert("focused".into(), crate::term::Term::new(pane));
                    ws.command_in(Command::Copy, window, cx);
                    text
                })
                .unwrap()
        });
    }

    #[::core::prelude::v1::test]
    fn malformed_copies_leave_the_clipboard_and_stop_reading() {
        with_test_clipboard_workspace(
            module_path!(),
            "malformed_copies_leave_the_clipboard_and_stop_reading",
            |handle, app| {
                let mut peer = Peer::new();
                let (tx, rx) = mpsc::unbounded_channel();
                let workspace = app.update(|cx| {
                    let workspace = open_fixture(handle, cx);
                    workspace.update(cx, |ws, cx| {
                        peer.install(ws);
                        ws.pump_events(rx, cx);
                    });
                    cx.write_to_clipboard(ClipboardItem::new_string("seed".into()));
                    workspace
                });
                let emit = |peer: &mut Peer, app: &mut TestApp, payload| {
                    assert!(tx.send(peer.send_event(clipboard_event("shown", "focused", payload))).is_ok());
                    app.run_until_parked();
                };
                for (index, (case, reply)) in [
                    ("one byte short", json!({"data": " oka", "eof": true})),
                    ("one byte over", json!({"data": " okays", "eof": false})),
                    ("empty part", json!({"data": "", "eof": false})),
                    ("no EOF field", json!({"data": " okay"})),
                    ("no EOF at the declared size", json!({"data": " okay", "eof": false})),
                ]
                .into_iter()
                .enumerate()
                {
                    let id = index as u64 + 1;
                    emit(&mut peer, app, json!({"id": id, "bytes": 8}));
                    let first = expect_read(&mut peer, id, 0);
                    peer.reply(&first, json!({"payload": {"data": "é!", "eof": false}}));
                    app.run_until_parked();
                    let second = expect_read(&mut peer, id, 3);
                    peer.reply(&second, json!({"payload": reply}));
                    app.run_until_parked();
                    assert_eq!(app.read(clipboard), "seed", "{case}");
                    peer.expect_quiet();
                    assert_eq!(app.update(|cx| take_toast(&workspace, cx)), None, "{case}");
                }
                for payload in
                    [json!({"id": 6, "text": "é", "bytes": 1}), json!({"id": 7, "bytes": 16 * 1024 * 1024 + 1})]
                {
                    emit(&mut peer, app, payload.clone());
                    assert_eq!(app.read(clipboard), "seed", "{payload}");
                    peer.expect_quiet();
                    assert_eq!(app.update(|cx| take_toast(&workspace, cx)), None, "{payload}");
                }
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_late_duplicate_in_another_window_cannot_overwrite_a_newer_copy() {
        with_test_clipboard_workspace(
            module_path!(),
            "a_late_duplicate_in_another_window_cannot_overwrite_a_newer_copy",
            |handle, app| {
                let event = json!({"id": 1, "text": "old copy"});
                let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
                let other = app.update(|cx| {
                    open_fixture(handle, cx);
                    deliver_payload(handle, "shown", "focused", event.clone(), cx);
                    assert_eq!(clipboard(cx), "old copy");
                    open_test_workspace(rt.handle(), cx)
                });
                app.update(|cx| other.update(cx, |_, window, _| window.activate_window()).unwrap());
                app.update(|cx| {
                    let workspace = open_fixture(other, cx);
                    workspace.update(cx, |ws, _| ws.server = "http://127.0.0.1:9000".into());
                    deliver_payload(other, "shown", "focused", json!({"id": 2, "text": "newer copy"}), cx);
                    assert_eq!(clipboard(cx), "newer copy");
                });
                app.advance_clock(Duration::from_secs(61));
                app.update(|cx| {
                    deliver_payload(other, "shown", "focused", event, cx);
                    assert_eq!(clipboard(cx), "newer copy");
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn clipboard_history_is_bounded_per_session() {
        let mut state = ClipboardState::default();
        let pane = |session: &str| ((Origin::Host("fixture".into()), session.into()), "pane".into());
        assert!(state.begin_copy(pane("other"), Some(0)).is_some());
        for id in 0..=CLIPBOARD_HISTORY as u64 {
            assert!(state.begin_copy(pane("shown"), Some(id)).is_some());
        }
        assert!(state.begin_copy(pane("shown"), Some(1)).is_none());
        assert!(state.begin_copy(pane("shown"), Some(0)).is_some());
        assert!(state.begin_copy(pane("other"), Some(0)).is_none());
    }

    #[::core::prelude::v1::test]
    fn cooldown_is_per_pane_and_prunes_expired_entries() {
        let mut state = ClipboardState::default();
        let start = Instant::now();
        let pane = |session: &str, block: &str| ((Origin::Host("fixture".into()), session.into()), block.into());
        assert!(state.should_toast(pane("one", "a"), start));
        assert!(state.should_toast(pane("one", "b"), start));
        assert!(state.should_toast(pane("two", "a"), start));
        assert!(!state.should_toast(pane("one", "a"), start + Duration::from_secs(9)));
        assert!(state.should_toast(pane("one", "a"), start + Duration::from_secs(10)));
        assert_eq!(state.blocked_until.len(), 1);
    }
}
