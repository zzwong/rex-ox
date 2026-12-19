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
pub(super) mod tests;
