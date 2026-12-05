//! OSC 52 writes belong to the pane the user is looking at and must not replace a newer copy.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use rex_core::{
    clipboard::{Chunk, Write},
    control::Control,
    server::canonical_address,
};
use serde_json::Value;

use super::{Workspace, presenters::Presenter};

const BLOCKED_NOTICE_INTERVAL: Duration = Duration::from_secs(10);
const CLIPBOARD_HISTORY: usize = 1024;

pub(super) type Source<'a> = (u64, Instant, &'a Window);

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
    instances: HashMap<String, Weak<RefCell<History>>>,
    next_copy: u64,
    last_written: u64,
}

impl Global for ClipboardState {}

impl ClipboardState {
    fn should_toast(&mut self, pane: PaneKey, now: Instant) -> bool {
        claim(&mut self.blocked_until, pane, now, BLOCKED_NOTICE_INTERVAL)
    }

    fn history(&mut self, instance: &str) -> Rc<RefCell<History>> {
        self.instances.retain(|_, history| history.strong_count() != 0);
        let entry = self.instances.entry(instance.to_owned()).or_default();
        entry.upgrade().unwrap_or_else(|| {
            let history = Rc::default();
            *entry = Rc::downgrade(&history);
            history
        })
    }

    fn reserve_copy(&mut self) -> u64 {
        self.next_copy += 1;
        self.next_copy
    }
}

pub(crate) fn mark_explicit_clipboard_write(cx: &mut App) {
    // Copy actions in any window supersede terminal reads already in flight.
    let state = cx.default_global::<ClipboardState>();
    state.last_written = state.reserve_copy();
}

pub(crate) fn write_explicit_clipboard(text: String, cx: &mut App) {
    mark_explicit_clipboard_write(cx);
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

#[derive(Default)]
struct History(HashMap<String, VecDeque<(String, u64)>>);

impl History {
    fn claim(&mut self, session: &str, block: &str, id: u64) -> bool {
        let history = self.0.entry(session.to_owned()).or_default();
        if history.iter().any(|(pane, copy)| pane == block && *copy == id) {
            return false;
        }
        if history.len() == CLIPBOARD_HISTORY {
            history.pop_front();
        }
        history.push_back((block.to_owned(), id));
        true
    }
}

pub(super) struct Binding {
    history: Rc<RefCell<History>>,
    connection: u64,
    client: Option<String>,
    admitted_at: Instant,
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
    surface: Presenter,
}

impl Workspace {
    pub(super) fn bind_clipboard(&mut self, instance: &str, connection: u64, cx: &mut Context<Self>) {
        if instance.trim().is_empty() || self.clipboard_binding.as_ref().is_some_and(|b| b.connection == connection) {
            return;
        }
        self.clipboard_binding = Some(Binding {
            // Join before releasing the dormant scope: it may be the same one.
            history: cx.default_global::<ClipboardState>().history(instance),
            connection,
            client: self.installed_control().and_then(|ctl| ctl.client_on_connection(connection)),
            admitted_at: Instant::now(),
        });
    }

    pub(super) fn resume_clipboard(&mut self, ctl: &Control, connection: u64) -> bool {
        let Some(binding) = &mut self.clipboard_binding else { return false };
        if ctl.same_client_on_connection(binding.connection, connection)
            && binding.client.as_ref().is_some_and(|id| ctl.client_on_connection(connection).as_ref() == Some(id))
        {
            binding.connection = connection;
            return true;
        }
        false
    }

    fn clipboard_pane(&self, block: &str) -> PaneKey {
        // The same pane may be reached through different server addresses.
        let host = self
            .snapshot()
            .block(block)
            .and_then(|block| block.raw()["host_id"].as_str())
            .filter(|host| !host.is_empty());
        let origin =
            host.map_or_else(|| Origin::Endpoint(canonical_address(self.endpoint())), |host| Origin::Host(host.into()));
        ((origin, self.shown_id().to_owned()), block.to_owned())
    }

    fn accept_clipboard_write(&mut self, block: &str, window: &Window, cx: &mut Context<Self>) -> Option<Presenter> {
        // A native chooser takes activation; an unanswered request need not have a window.
        if let Some(token) = self.active_presenter_token(cx) {
            return (self.presenter_input_block(token) == Some(block)
                && !self.was_destroyed()
                && !self.pane_is_closed(block))
            .then_some(Presenter::Window(token));
        }
        if !window.is_window_active()
            || !cx.active_window().is_some_and(|active| active.window_id() == self.surface.window_handle.window_id())
        {
            return None;
        }
        let dialog_open = window.has_active_prompt()
            || self.palette.is_some()
            || self.ssh_ask.is_some()
            || self.has_waiting_question()
            || self.pending_terminal_link.is_some()
            || self.rename.is_some();
        if !dialog_open && self.chosen_pane() == Some(block) && !self.was_destroyed() && !self.pane_is_closed(block) {
            return Some(Presenter::Main);
        }
        let now = cx.background_executor().now();
        if cx.default_global::<ClipboardState>().should_toast(self.clipboard_pane(block), now) {
            self.toast("Blocked a clipboard write from a background pane", false);
            cx.notify();
        }
        None
    }

    fn write_osc_clipboard(&mut self, copy: u64, text: String, cx: &mut Context<Self>) {
        cx.default_global::<ClipboardState>().last_written = copy;
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast("Copied from the terminal", false);
        cx.notify();
    }

    fn accept_clipboard_read(&mut self, source: &ReadSource, window: &Window, cx: &mut Context<Self>) -> bool {
        cx.entity_id() == source.origin
            && self.shown_id() == source.session
            && self.incarnation() == source.control_incarnation
            && self.current_control(source.connection)
            // A slow read must not undo a later clipboard write.
            && cx.global::<ClipboardState>().last_written < source.copy
            && self.accept_clipboard_write(&source.block, window, cx) == Some(source.surface)
    }

    pub(super) fn on_clipboard_written(&mut self, ev: &Value, source: Source<'_>, cx: &mut Context<Self>) {
        let (connection, received_at, window) = source;
        if !self.current_control(connection) || matches!(self.status(), super::Link::Lost(_)) {
            return;
        }
        let Some(block) = ev["block_id"].as_str() else { return };
        let fields = &ev["payload"];
        let Some(write) = Write::parse(fields) else { return };
        let id = fields["id"].as_u64();
        if id.is_some()
            && self.clipboard_binding.as_ref().is_none_or(|b| b.connection != connection || received_at < b.admitted_at)
        {
            return;
        }
        let Some(surface) = self.accept_clipboard_write(block, window, cx) else { return };
        // Focus can move between windows while another delivery is still queued.
        if let (Some(id), Some(binding)) = (id, &self.clipboard_binding)
            && !binding.history.borrow_mut().claim(self.shown_id(), block, id)
        {
            return;
        }
        let copy = cx.default_global::<ClipboardState>().reserve_copy();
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
            session: self.shown_id().to_owned(),
            block: block.to_owned(),
            control_incarnation: self.incarnation(),
            connection,
            copy,
            surface,
        };
        cx.spawn(async move |_, cx| {
            let text = loop {
                let Ok(Some(reply)) = handle.update(cx, |ws, window, cx| {
                    if !ws.accept_clipboard_read(&source, window, cx) {
                        return None;
                    }
                    let request = ws.installed_control()?.request_on_connection(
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
    use tokio::{io::AsyncWriteExt, net::TcpListener, runtime::Runtime, sync::mpsc};
    use tokio_tungstenite::tungstenite::Message;

    use super::*;
    use crate::{
        palette::Mode,
        workspace::{
            Command,
            tests::{
                TestPeer, accept_test_stream_as, open_test_workspace, reinstall_test_control_at_accepted_epoch,
                test_workspace_root, test_workspace_root_at, with_test_clipboard_workspace, with_test_workspace_using,
            },
        },
    };

    struct Peer {
        rt: Runtime,
        listener: TcpListener,
        socket: TestPeer,
        events: mpsc::UnboundedReceiver<Event>,
        ctl: Control,
    }

    impl Peer {
        fn new() -> Self {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let listener = rt.block_on(async { TcpListener::bind("127.0.0.1:0").await.unwrap() });
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let (ctl, socket) =
                rt.block_on(async { tokio::join!(Control::connect(&endpoint), Self::accept(&listener, false)) });
            let (ctl, events) = ctl.unwrap();
            Self { rt, listener, socket, events, ctl }
        }

        async fn accept(listener: &TcpListener, resumed: bool) -> TestPeer {
            tokio::time::timeout(Duration::from_secs(5), async {
                let (stream, _) = listener.accept().await.unwrap();
                accept_test_stream_as(stream, resumed, 1_048_576, &listener.local_addr().unwrap().to_string()).await
            })
            .await
            .unwrap()
        }

        fn reconnect(&mut self, resumed: bool) -> [Event; 2] {
            self.rt.block_on(async {
                self.socket.get_mut().shutdown().await.unwrap();
                self.socket = Self::accept(&self.listener, resumed).await;
                let events = [self.events.recv().await.unwrap(), self.events.recv().await.unwrap()];
                assert!(matches!(events, [Event::Lost(_), Event::Back { resumed: actual, .. }] if actual == resumed));
                events
            })
        }

        fn install(&self, ws: &mut Workspace) {
            ws.rt = self.rt.handle().clone();
            crate::workspace::tests::bootstrap_test_control(ws, self.ctl.clone(), self.ctl.connection());
        }

        fn request(&mut self, method: &str) -> Value {
            let value = self.next_request();
            assert_eq!(value["method"], method, "{value}");
            value
        }

        fn next_request(&mut self) -> Value {
            let message =
                self.rt.block_on(async { tokio::time::timeout(Duration::from_secs(2), self.socket.next()).await });
            serde_json::from_str(message.expect("missing request").unwrap().unwrap().into_text().unwrap().as_str())
                .unwrap()
        }

        fn send_event(&mut self, event: Value) -> Event {
            self.send_event_at(1, event)
        }

        fn send_event_at(&mut self, seq: u64, event: Value) -> Event {
            let wire = json!({"type": "event", "seq": seq, "payload": event});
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

        fn expect_no_subscription(&mut self) {
            if let Some(req) = self
                .rt
                .block_on(async { tokio::time::timeout(Duration::from_millis(50), self.socket.next()).await.ok() })
            {
                let req: Value = serde_json::from_str(req.unwrap().unwrap().into_text().unwrap().as_str()).unwrap();
                assert_eq!(req["method"], "help.all");
                self.expect_quiet();
            }
        }

        fn expect_quiet(&mut self) {
            assert!(self.rt.block_on(async {
                tokio::time::timeout(Duration::from_millis(50), self.socket.next()).await.is_err()
            }));
        }
    }

    fn open_fixture(handle: WindowHandle<Workspace>, peer: &Peer, cx: &mut App) -> Entity<Workspace> {
        assert_eq!(handle.is_active(cx), Some(true));
        let workspace = handle.entity(cx).unwrap();
        workspace.update(cx, |ws, _| {
            peer.install(ws);
            crate::workspace::tests::show_test_session(ws, "shown");
            // Clipboard events use control; this fixture doesn't open terminal data streams.
            crate::workspace::tests::show_test_snapshot(ws, json!({"active_window_id": "front", "windows": [
                {"window_id": "front", "focused_block_id": "focused", "layers": [
                    {"blocks": [
                        {"block_id": "focused", "host_id": "fixture-host", "owner": "fixture", "flavor": "fixture.clipboard"},
                        {"block_id": "unfocused", "owner": "fixture", "flavor": "fixture.clipboard"}
                    ]}
                ]},
                {"window_id": "other", "focused_block_id": "other-pane", "layers": [
                    {"blocks": [{"block_id": "other-pane", "owner": "fixture", "flavor": "fixture.clipboard"}]}
                ]}
            ]}));
        });
        workspace
    }

    fn open_reconnecting_fixture(handle: WindowHandle<Workspace>, peer: &Peer, cx: &mut App) -> Entity<Workspace> {
        let endpoint = format!("http://{}", peer.listener.local_addr().unwrap());
        handle
            .update(cx, |ws, window, cx| {
                let local = ws.local_server.clone();
                window.replace_root(cx, |window, cx| {
                    let mut ws = test_workspace_root_at(peer.rt.handle(), &endpoint, window, cx);
                    // The reconnect's home-host read belongs to a different endpoint.
                    ws.local_server = local;
                    ws
                });
            })
            .unwrap();
        open_fixture(handle, peer, cx)
    }

    fn deliver(handle: WindowHandle<Workspace>, session: &str, block: &str, text: &str, cx: &mut App) {
        deliver_payload(handle, session, block, json!({"text": text}), cx);
    }

    fn deliver_payload(handle: WindowHandle<Workspace>, session: &str, block: &str, payload: Value, cx: &mut App) {
        handle
            .update(cx, |ws, window, cx| {
                ws.on_server_event(
                    1,
                    &clipboard_event(session, block, payload),
                    (ws.accepted_epoch(), Instant::now(), window),
                    cx,
                );
            })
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
                    let workspace = open_fixture(handle, &peer, cx);
                    workspace.update(cx, |ws, cx| {
                        ws.bind_clipboard("fixture", peer.ctl.connection(), cx);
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
            let peer = Peer::new();
            let workspace = open_fixture(handle, &peer, cx);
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
    fn lent_pane_can_copy_only_with_its_presenter_active() {
        use crate::workspace::presenters::Scope;

        with_test_workspace_using(
            module_path!(),
            "lent_pane_can_copy_only_with_its_presenter_active",
            true,
            |handle, cx| {
                let peer = Peer::new();
                let workspace = open_fixture(handle, &peer, cx);
                let presenter = workspace.update(cx, |ws, cx| {
                    let mut view = ws.snapshot().raw().clone();
                    view["windows"][0]["layers"][0] = json!({
                        "kind": "floating", "layer_id": "float", "layout": {"block_id": "focused"},
                        "blocks": [{"block_id": "focused", "flavor": "fixture.clipboard"}]
                    });
                    crate::workspace::tests::show_test_snapshot(ws, view);
                    ws.open_test_presenter_scope(
                        Scope::Layer { tab: "front".into(), layer: "float".into(), block: "focused".into() },
                        cx,
                    )
                });
                cx.update_window(presenter, |_, window, _| window.activate_window()).unwrap();
                assert_eq!(cx.active_window(), Some(presenter));
                deliver(handle, "shown", "focused", "from presenter", cx);
                assert_eq!(clipboard(cx), "from presenter");
                handle.update(cx, |_, window, _| window.activate_window()).unwrap();
                deliver(handle, "shown", "focused", "not from main", cx);
                assert_eq!(clipboard(cx), "from presenter");
            },
        );
    }

    #[::core::prelude::v1::test]
    fn inactive_window_does_not_copy_or_start_a_cooldown() {
        with_test_workspace_using(
            module_path!(),
            "inactive_window_does_not_copy_or_start_a_cooldown",
            true,
            |handle, cx| {
                let peer = Peer::new();
                let workspace = open_fixture(handle, &peer, cx);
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
            let peer = Peer::new();
            let workspace = open_fixture(handle, &peer, cx);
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

            handle
                .update(cx, |ws, window, cx| {
                    crate::workspace::tests::mark_test_attached(ws);
                    ws.local_server = ws.endpoint().to_owned();
                    ws.note_pane_key();
                    ws.prompt_requested(
                        ws.accepted_epoch(),
                        &json!({"call_id": "fixture", "prompt": {"kind": "input"}}),
                        Instant::now(),
                        window,
                        cx,
                    );
                    assert!(ws.has_waiting_question());
                })
                .unwrap();
            assert_blocked(cx);
            workspace.update(cx, |ws, cx| ws.prompt_ended(ws.accepted_epoch(), &json!({"call_id":"fixture"}), cx));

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
                let mut peer = Peer::new();
                let workspace = open_fixture(handle, &peer, cx);
                deliver(handle, "shown", "focused", "original copy", cx);
                workspace.update(cx, |ws, cx| {
                    ws.focus_pane("unfocused", cx);
                    ws.on_view(ws.snapshot().raw().clone());
                });
                let focus = peer.request("session.focus_block");
                assert_eq!(focus["payload"]["block_id"], "unfocused");
                peer.reply(&focus, json!({"payload": {"revision": 1}}));
                handle
                    .update(cx, |ws, window, cx| {
                        ws.on_server_event(
                            1,
                            &session_event("shown", "session_view_changed", json!({"revision": 1})),
                            (peer.ctl.connection(), Instant::now(), window),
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
                    let mut view = ws.snapshot().raw().clone();
                    view["revision"] = json!(1);
                    view["windows"][0]["focused_block_id"] = json!("unfocused");
                    ws.on_view(view);
                });
                deliver(handle, "shown", "focused", "clicked back", cx);
                deliver(handle, "shown", "unfocused", "late view's pane", cx);
                assert_eq!(clipboard(cx), "clicked back");

                peer.reply(&focus, json!({"payload": {"revision": 2}}));
                workspace.update(cx, |ws, _| {
                    let mut view = ws.snapshot().raw().clone();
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
                let mut peer = Peer::new();
                open_fixture(handle, &peer, cx);
                deliver(handle, "shown", "focused", "original copy", cx);
                handle
                    .update(cx, |ws, window, cx| {
                        ws.on_server_event(
                            1,
                            &session_event(
                                "shown",
                                "window_label_changed",
                                json!({"window_id": "other", "label": "Renamed"}),
                            ),
                            (peer.ctl.connection(), Instant::now(), window),
                            cx,
                        );
                        ws.on_server_event(
                            2,
                            &session_event("shown", "session_view_changed", json!({"revision": 1})),
                            (peer.ctl.connection(), Instant::now(), window),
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
                let peer = Peer::new();
                app.update(|cx| open_fixture(handle, &peer, cx).update(cx, |ws, cx| ws.insert_file(cx)));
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
                let (mut tx, rx) = mpsc::unbounded_channel();
                let workspace = app.update(|cx| {
                    let workspace = open_fixture(handle, &peer, cx);
                    workspace.update(cx, |ws, cx| {
                        ws.bind_clipboard("fixture", peer.ctl.connection(), cx);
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
                        "session" => {
                            workspace.update(cx, |ws, _| crate::workspace::tests::show_test_session(ws, "not shown"))
                        }
                        "incarnation" => workspace.update(cx, |ws, _| reinstall_test_control_at_accepted_epoch(ws)),
                        "connection" => {
                            workspace.update(cx, |ws, _| crate::workspace::tests::accept_test_later_handshake(ws))
                        }
                        "newer copy" => {
                            deliver(handle, "shown", "focused", "newer copy", cx);
                            expected = "newer copy";
                        }
                        "focus" => workspace.update(cx, |ws, _| {
                            let mut snapshot = ws.snapshot().raw().clone();
                            snapshot["windows"][0]["focused_block_id"] = json!("unfocused");
                            crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        }),
                        "root" => {
                            let view = workspace.read(cx).snapshot().raw().clone();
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
                                        crate::workspace::tests::show_test_session(&mut ws, "shown");
                                        crate::workspace::tests::show_test_snapshot(&mut ws, view);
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
                        workspace.update(cx, |ws, cx| {
                            crate::workspace::tests::show_test_session(ws, "shown");
                            peer.install(ws);
                            // Each installation has its own event pump.
                            let (events, rx) = mpsc::unbounded_channel();
                            ws.pump_events(rx, cx);
                            tx = events;
                            let mut snapshot = ws.snapshot().raw().clone();
                            snapshot["windows"][0]["focused_block_id"] = json!("focused");
                            crate::workspace::tests::show_test_snapshot(ws, snapshot);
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
                open_fixture(handle, &peer, cx).update(cx, |ws, cx| {
                    ws.bind_clipboard("fixture", peer.ctl.connection(), cx);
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

    fn palette_clipboard_action(
        name: &str,
        action: impl Fn() -> Box<dyn Action> + 'static,
        selected: bool,
        masked: bool,
        cut: bool,
    ) {
        with_pending_clipboard_read(module_path!(), name, move |handle, cx| {
            const TEXT: &str = "fixture palette query";
            let input = handle
                .update(cx, |ws, window, cx| {
                    ws.open_palette(Mode::Commands, window, cx);
                    let input = ws.palette.as_ref().unwrap().input.clone();
                    input.update(cx, |input, cx| {
                        input.set_value(TEXT, window, cx);
                        input.set_masked(masked, window, cx);
                        input.set_selected_range(if selected { 0..TEXT.len() } else { 0..0 }, cx);
                    });
                    input
                })
                .unwrap();
            let copied = selected && !masked;
            cx.update_window(handle.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                let focus = input.focus_handle(cx);
                assert!(focus.is_focused(window));
                focus.dispatch_action(action().as_ref(), window, cx);
            })
            .unwrap();
            assert_eq!(input.read(cx).unmask_value().as_ref(), if cut && copied { "" } else { TEXT });
            handle.update(cx, |ws, window, cx| ws.close_palette(window, cx)).unwrap();
            copied.then(|| TEXT.into())
        });
    }

    #[::core::prelude::v1::test]
    fn clipboard_palette_copy_wins_over_a_pending_read() {
        palette_clipboard_action(
            "clipboard_palette_copy_wins_over_a_pending_read",
            || Box::new(gpui_kit::component::input::Copy),
            true,
            false,
            false,
        );
    }

    #[::core::prelude::v1::test]
    fn clipboard_palette_cut_wins_over_a_pending_read() {
        palette_clipboard_action(
            "clipboard_palette_cut_wins_over_a_pending_read",
            || Box::new(gpui_kit::component::input::Cut),
            true,
            false,
            true,
        );
    }

    #[::core::prelude::v1::test]
    fn clipboard_empty_palette_selection_leaves_a_pending_read_alone() {
        palette_clipboard_action(
            "clipboard_empty_palette_selection_leaves_a_pending_read_alone",
            || Box::new(gpui_kit::component::input::Copy),
            false,
            false,
            false,
        );
    }

    #[::core::prelude::v1::test]
    fn clipboard_masked_palette_selection_leaves_a_pending_read_alone() {
        palette_clipboard_action(
            "clipboard_masked_palette_selection_leaves_a_pending_read_alone",
            || Box::new(gpui_kit::component::input::Cut),
            true,
            true,
            true,
        );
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
                    crate::workspace::tests::install_test_mirror(ws, "focused", pane);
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
                    let workspace = open_fixture(handle, &peer, cx);
                    workspace.update(cx, |ws, cx| {
                        ws.bind_clipboard("fixture", peer.ctl.connection(), cx);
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

    fn clipboard_pump(ws: &Entity<Workspace>, instance: &str, cx: &mut App) -> mpsc::UnboundedSender<Event> {
        let (tx, rx) = mpsc::unbounded_channel();
        ws.update(cx, |ws, cx| {
            ws.attachments = Some(crate::attachments::Attachments::new(
                ws.installed_control().unwrap().clone(),
                ws.accepted_epoch(),
                "shown".into(),
            ));
            ws.bind_clipboard(instance, ws.accepted_epoch(), cx);
            ws.pump_events(rx, cx);
        });
        tx
    }

    #[::core::prelude::v1::test]
    fn clipboard_recovery_waits_for_proof_only_without_continuity() {
        with_test_clipboard_workspace(
            module_path!(),
            "clipboard_recovery_waits_for_proof_only_without_continuity",
            |handle, app| {
                let mut peer = Peer::new();
                let tx = app.update(|cx| clipboard_pump(&open_reconnecting_fixture(handle, &peer, cx), "A", cx));
                let event = |id, text: &str| clipboard_event("shown", "focused", json!({"id":id,"text":text}));
                let emit = |peer: &mut Peer, id: u64, text: &str| {
                    tx.send(peer.send_event_at(id + 1, event(id, text))).unwrap()
                };
                for id in 1..=33 {
                    let text = format!("A{id}");
                    emit(&mut peer, id, &text);
                    app.run_until_parked();
                    assert_eq!(app.read(clipboard), text);
                }
                let stale_inline = peer.send_event(clipboard_event("shown", "focused", json!({"text":"stale inline"})));
                let stale_read = peer.send_event(clipboard_event("shown", "focused", json!({"id":35,"bytes":8})));
                let recover = |app: &mut TestApp, peer: &mut Peer, resumes: &[bool]| {
                    for &resumed in resumes {
                        for step in peer.reconnect(resumed) {
                            tx.send(step).unwrap();
                        }
                    }
                    app.run_until_parked();
                    let mut subscribed = false;
                    loop {
                        let req = peer.next_request();
                        match req["method"].as_str().unwrap() {
                            "client.keymap" => break (req, subscribed),
                            "session.attach_all" if resumes == [true] => subscribed = true,
                            method => assert_eq!(method, "help.all"),
                        }
                    }
                };
                let subscription = |peer: &mut Peer| loop {
                    let req = peer.next_request();
                    if req["method"] == "session.attach_all" {
                        break;
                    }
                    assert_eq!(req["method"], "help.all");
                };
                let (keymap, subscribed) = recover(app, &mut peer, &[true]);
                if !subscribed {
                    subscription(&mut peer); // A continuous resume doesn't wait for keymap.
                }
                tx.send(stale_inline).unwrap();
                tx.send(stale_read).unwrap();
                emit(&mut peer, 1, "A1");
                app.run_until_parked();
                peer.expect_no_subscription();
                assert_eq!(app.read(clipboard), "A33");
                emit(&mut peer, 34, "A34");
                app.run_until_parked();
                assert_eq!(app.read(clipboard), "A34");
                peer.reply(&keymap, json!({"payload":{"config":{"instance_id":"A"}}}));
                app.run_until_parked();

                for (resumes, proof, new_run) in [
                    (&[false, true][..], json!({"payload":{"config":{"instance_id":"A"}}}), false),
                    (&[false][..], json!({"error":{"code":"method_not_found","message":"fixture"}}), false),
                    (&[false][..], json!({"payload":{"config":{"instance_id":"  "}}}), false),
                    (&[false][..], json!({"payload":{"config":{"instance_id":"B"}}}), true),
                ] {
                    let (keymap, _) = recover(app, &mut peer, resumes);
                    // Drive the reader while proof is outstanding, but hold one event from the UI.
                    let early = peer.send_event(event(35, "early"));
                    emit(&mut peer, 36, "unproven");
                    app.run_until_parked();
                    app.update(|cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string("desktop".into()));
                    });
                    // The help read, unlike the subscription, is allowed to run ahead.
                    peer.expect_no_subscription();
                    peer.reply(&keymap, proof);
                    app.run_until_parked();
                    subscription(&mut peer);
                    tx.send(early).unwrap();
                    app.run_until_parked();
                    assert_eq!(app.read(clipboard), "desktop");
                    emit(&mut peer, 1, "A1"); // Same text and ID on a new process.
                    app.run_until_parked();
                    assert_eq!(app.read(clipboard), if new_run { "A1" } else { "desktop" });
                    assert_eq!(app.read(|cx| cx.global::<ClipboardState>().last_written), 34 + u64::from(new_run));
                }
                for (id, text) in [(2, "B2"), (3, "B3")] {
                    emit(&mut peer, id, text);
                    app.run_until_parked();
                    assert_eq!(app.read(clipboard), text);
                }
                assert_eq!(app.read(|cx| cx.global::<ClipboardState>().last_written), 37);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_late_duplicate_in_another_window_cannot_overwrite_a_newer_copy() {
        with_test_clipboard_workspace(
            module_path!(),
            "a_late_duplicate_in_another_window_cannot_overwrite_a_newer_copy",
            |handle, app| {
                let event = clipboard_event("shown", "focused", json!({"id": 1, "text": "old copy"}));
                let (mut a, mut b) = (Peer::new(), Peer::new());
                assert_ne!(a.ctl.client_on_connection(1), b.ctl.client_on_connection(1));
                let (other, first, tx_a) = app.update(|cx| {
                    let first = open_fixture(handle, &a, cx);
                    let tx = clipboard_pump(&first, "B", cx);
                    (open_test_workspace(b.rt.handle(), cx), first, tx)
                });
                app.update(|cx| other.update(cx, |_, window, _| window.activate_window()).unwrap());
                let (second, tx_b) = app.update(|cx| {
                    let second = open_fixture(other, &b, cx);
                    let tx = clipboard_pump(&second, "B", cx);
                    (second, tx)
                });
                tx_a.send(a.send_event_at(12, event.clone())).unwrap(); // Inactive delivery does not claim.
                tx_b.send(b.send_event_at(23, event.clone())).unwrap();
                app.run_until_parked();
                assert_eq!(app.read(clipboard), "old copy");
                app.update(|cx| {
                    assert_eq!(take_toast(&first, cx), None);
                    assert_eq!(take_toast(&second, cx).as_deref(), Some("Copied from the terminal"));
                    cx.write_to_clipboard(ClipboardItem::new_string("newer copy".into()));
                    handle.update(cx, |_, window, _| window.activate_window()).unwrap();
                });
                app.advance_clock(Duration::from_secs(61));
                tx_a.send(a.send_event_at(34, event)).unwrap();
                deliver_large(&mut a, &tx_a, app, 1, "focused");
                a.expect_quiet();
                assert_eq!(app.read(clipboard), "newer copy");
                assert_eq!(app.update(|cx| take_toast(&first, cx)), None);
                assert_eq!(app.read(|cx| cx.global::<ClipboardState>().last_written), 1);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn clipboard_recovery_reply_order_preserves_latest_shortcuts_and_own_readiness() {
        clipboard_recovery_reply_order(
            stringify!(clipboard_recovery_reply_order_preserves_latest_shortcuts_and_own_readiness),
            false,
        );
    }

    #[::core::prelude::v1::test]
    fn clipboard_recovery_newer_reply_first_preserves_own_readiness() {
        clipboard_recovery_reply_order(stringify!(clipboard_recovery_newer_reply_first_preserves_own_readiness), true);
    }

    fn clipboard_recovery_reply_order(name: &str, newer_first: bool) {
        with_test_clipboard_workspace(module_path!(), name, |handle, app| {
            let mut peer = Peer::new();
            let (workspace, tx) = app.update(|cx| {
                let workspace = open_reconnecting_fixture(handle, &peer, cx);
                let tx = clipboard_pump(&workspace, "A", cx);
                (workspace, tx)
            });
            let before = app.read(|cx| cx.global::<ClipboardState>().last_written);
            let previous_hash = app.read(|cx| workspace.read(cx).server_keymap.as_ref().map(|m| m.hash.clone()));
            for event in peer.reconnect(false) {
                tx.send(event).unwrap();
            }
            app.run_until_parked();
            let next_keymap = |peer: &mut Peer| loop {
                let request = peer.next_request();
                match request["method"].as_str().unwrap() {
                    "client.keymap" => break request,
                    method => assert_eq!(method, "help.all"),
                }
            };
            let recovery = next_keymap(&mut peer);
            app.update(|cx| workspace.update(cx, |ws, _| ws.fetch_keymap()));
            app.run_until_parked();
            let newer = next_keymap(&mut peer);
            let newest = app.read(|cx| workspace.read(cx).keymap_request);
            assert_ne!(recovery["id"], newer["id"]);
            peer.expect_no_subscription();

            let reply = |peer: &mut Peer, request: &Value, hash: &str| {
                peer.reply(request, json!({"payload":{"config":{"instance_id":"B","hash":hash}}}));
            };
            if newer_first {
                reply(&mut peer, &newer, "newer");
                app.run_until_parked();
                peer.expect_no_subscription();
                app.read(|cx| {
                    let ws = workspace.read(cx);
                    assert_eq!(ws.server_keymap.as_ref().map(|m| m.hash.as_str()), Some("newer"));
                    assert_eq!(ws.keymap_stamp, Some((ws.accepted_epoch(), newest)));
                });
            }

            reply(&mut peer, &recovery, "recovery");
            app.run_until_parked();
            loop {
                let request = peer.next_request();
                match request["method"].as_str().unwrap() {
                    "session.attach_all" => break,
                    method => assert_eq!(method, "help.all"),
                }
            }
            if !newer_first {
                app.read(|cx| {
                    let ws = workspace.read(cx);
                    assert_eq!(ws.server_keymap.as_ref().map(|m| &m.hash), previous_hash.as_ref());
                    assert_ne!(ws.keymap_stamp, Some((ws.accepted_epoch(), newest)));
                });
                reply(&mut peer, &newer, "newer");
                app.run_until_parked();
            }

            peer.expect_no_subscription();
            app.read(|cx| {
                let ws = workspace.read(cx);
                assert_eq!(ws.server_keymap.as_ref().map(|m| m.hash.as_str()), Some("newer"));
                assert_eq!(ws.keymap_stamp, Some((ws.accepted_epoch(), newest)));
                assert_eq!(ws.clipboard_binding.as_ref().map(|b| b.connection), Some(ws.accepted_epoch()));
                assert_eq!(cx.global::<ClipboardState>().last_written, before);
            });
        });
    }

    #[::core::prelude::v1::test]
    fn clipboard_proof_cannot_cross_a_root_replacement() {
        with_test_clipboard_workspace(
            module_path!(),
            "clipboard_proof_cannot_cross_a_root_replacement",
            |handle, app| {
                let (mut old_peer, new_peer) = (Peer::new(), Peer::new());
                let (ready, mut proof) = tokio::sync::oneshot::channel();
                let old = app.update(|cx| {
                    let old = open_fixture(handle, &old_peer, cx);
                    old.update(cx, |ws, _| ws.fetch_keymap_with_completion(Some(ready)));
                    old
                });
                let keymap = old_peer.request("client.keymap");
                let new = app.update(|cx| {
                    handle
                        .update(cx, |_, window, cx| {
                            window.replace_root(cx, |window, cx| test_workspace_root(new_peer.rt.handle(), window, cx));
                        })
                        .unwrap();
                    open_fixture(handle, &new_peer, cx)
                });
                assert_eq!(old_peer.ctl.connection(), new_peer.ctl.connection());
                old_peer.reply(&keymap, json!({"payload":{"config":{"instance_id":"old"}}}));
                app.run_until_parked();
                assert!(matches!(proof.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Closed)));
                app.read(|cx| {
                    assert!(old.read(cx).clipboard_binding.is_none());
                    assert!(new.read(cx).clipboard_binding.is_none());
                });

                let (ready, mut foreign_proof) = tokio::sync::oneshot::channel();
                app.update(|cx| {
                    new.update(cx, |ws, _| {
                        let client = format!("foreign-{}", ws.installed_control().unwrap().client_id);
                        ws.msg_tx
                            .send(crate::workspace::Msg::Keymap {
                                client,
                                incarnation: ws.incarnation(),
                                connection: ws.accepted_epoch(),
                                request: ws.keymap_request,
                                value: Some(json!({"config":{"instance_id":"foreign"}})),
                                ready: Some(ready),
                            })
                            .unwrap();
                    });
                });
                app.run_until_parked();
                assert!(matches!(foreign_proof.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Closed)));
                app.read(|cx| {
                    let ws = new.read(cx);
                    assert!(ws.clipboard_binding.is_none());
                    assert!(ws.keymap_stamp.is_none());
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn clipboard_history_is_bounded_per_session() {
        let mut state = ClipboardState::default();
        let a = state.history("A");
        let b = state.history("B");
        assert!(a.borrow_mut().claim("other", "pane", 0));
        for id in 0..=CLIPBOARD_HISTORY as u64 {
            assert!(a.borrow_mut().claim("shown", "pane", id));
        }
        assert!(!a.borrow_mut().claim("shown", "pane", 1));
        assert!(b.borrow_mut().claim("shown", "pane", 1));
        assert!(a.borrow_mut().claim("shown", "pane", 0));
        assert!(!a.borrow_mut().claim("other", "pane", 0));
        let same = state.history("A");
        drop(a);
        assert!(!same.borrow_mut().claim("shown", "pane", 2));
        drop(same);
        assert!(state.history("A").borrow_mut().claim("shown", "pane", 2));
        assert!(!b.borrow_mut().claim("shown", "pane", 1));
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
