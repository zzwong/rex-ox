//! Forward Port: reach a port on the server's machine from this one, such
//! as a development server a program in a pane started. The palette lists
//! the ports the target pane's programs listen on, takes any other port
//! typed, and offers to stop the forwards running.

use rex_core::{ports, tunnel};
use serde_json::Value;

use crate::{
    icons::IconName,
    palette::{Action, Glyph, Item, Mode},
    workspace::{Msg, Workspace, create_notice::CreatedThing},
};
use gpui_kit::{prelude::*, *};

mod picker;
#[cfg(test)]
mod picker_tests;

pub(crate) use picker::{Listener, Picker, PortList, Scan, Stamp, Target};

const MAX_FORWARDS: usize = 16;

pub(crate) struct Forward {
    pub tunnel: tunnel::Forward,
    pub open: Option<OpenForward>,
}

pub(crate) struct OpenForward {
    pub host: String,
    pub port: u16,
    pub kind: OpenKind,
    pub _attachment: crate::attachments::ForwardAttachment,
}

pub(crate) enum OpenKind {
    /// A loopback link, opened under its own `.localhost` name.
    Link { name: String },
    /// A sign-in link's redirect, on the same port here as on the server.
    SignIn {
        bind: std::net::IpAddr,
        /// Counts the requests that restarted its time limit.
        limit: u64,
        /// The limit ran out while a request held the forward, which closes
        /// it unless that request restarts the limit.
        expired: bool,
    },
}

/// What makes two automatic forwards the same. A sign-in forward is known by
/// the port it holds here, which a link forward never chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenKey<'a> {
    Link(&'a str, u16),
    SignIn(u16),
}

impl OpenForward {
    fn key(&self) -> OpenKey<'_> {
        match self.kind {
            OpenKind::Link { .. } => OpenKey::Link(&self.host, self.port),
            OpenKind::SignIn { .. } => OpenKey::SignIn(self.port),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OpenSlot {
    Reuse(usize),
    Create,
    Replace(usize),
    Full,
}

/// The slot a manual forward starts in. A manual forward is never evicted: it
/// takes a free slot, or the oldest automatic forward's when all are used.
#[derive(Debug, PartialEq, Eq)]
enum ManualSlot {
    Start,
    Evict(usize),
    Full,
}

fn manual_slot(forwards: impl ExactSizeIterator<Item = bool>) -> ManualSlot {
    let len = forwards.len();
    let oldest_open = forwards.enumerate().find_map(|(i, open)| open.then_some(i));
    if len < MAX_FORWARDS { ManualSlot::Start } else { oldest_open.map_or(ManualSlot::Full, ManualSlot::Evict) }
}

fn open_slot<'a>(forwards: impl ExactSizeIterator<Item = Option<OpenKey<'a>>>, key: OpenKey) -> OpenSlot {
    let len = forwards.len();
    let mut oldest_open = None;
    for (i, target) in forwards.enumerate().filter_map(|(i, target)| Some((i, target?))) {
        if target == key {
            return OpenSlot::Reuse(i);
        }
        oldest_open.get_or_insert(i);
    }
    if len < MAX_FORWARDS { OpenSlot::Create } else { oldest_open.map_or(OpenSlot::Full, OpenSlot::Replace) }
}

/// A forward running, as the palette lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Running {
    incarnation: u64,
    connection: Option<u64>,
    pub block: String,
    pub local: String,
    pub target: String,
}

/// Reads typed text as a port, or `host:port`, on the server's machine.
pub fn parse_target(text: &str) -> Option<(String, u16)> {
    let text = text.trim();
    let (host, port) = match text.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() => (h.trim_start_matches('[').trim_end_matches(']'), p),
        _ => ("127.0.0.1", text),
    };
    let port: u16 = port.parse().ok().filter(|p| *p > 0)?;
    (!host.contains(char::is_whitespace)).then(|| (host.to_owned(), port))
}

fn endpoint(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

impl Picker {
    pub fn rows(&self, query: &str) -> Vec<Item> {
        let q = query.trim();
        let typed = parse_target(q);
        let mut typed_matches = false;
        let mut items = Vec::new();
        for h in self.hints() {
            let listener = &h.listener;
            let host = listener.host();
            let port = listener.port;
            let destination = endpoint(&host, port);
            let same =
                typed.as_ref().is_some_and(|(typed_host, typed_port)| typed_host == &host && *typed_port == port);
            if !same && !port.to_string().starts_with(q) && !destination.starts_with(q) {
                continue;
            }
            typed_matches |= same;
            let title = if listener.address.is_unspecified() {
                format!("Forward {destination} (binds {})", listener.address)
            } else {
                format!("Forward {destination}")
            };
            items.push(Item {
                detail: h.program.clone(),
                glyph: Glyph::Icon(IconName::Plug),
                ..Item::new(&title, Action::ForwardHint(self.stamp, listener.clone()))
            });
        }
        if let Some((host, port)) = typed.filter(|_| !typed_matches || self.recovering()) {
            let title = if q.contains(':') {
                format!("Forward {}", endpoint(&host, port))
            } else {
                format!("Forward Port {port}")
            };
            items.insert(
                0,
                Item {
                    detail: typed_matches.then(|| "Manual entry".into()),
                    glyph: Glyph::Icon(IconName::Plug),
                    ..Item::new(&title, Action::Forward(host, port))
                },
            );
        }
        items.extend(self.stop_rows(q));
        if q.is_empty() && self.can_refresh() {
            items.push(Item {
                glyph: Glyph::Icon(IconName::RotateCcw),
                ..Item::new("Refresh Suggestions", Action::RefreshForwardHints(self.stamp.input))
            });
        }
        items
    }

    pub fn stop_rows(&self, query: &str) -> impl Iterator<Item = Item> {
        let q = query.trim();
        self.running.iter().filter(move |r| r.local.contains(q) || r.target.contains(q)).map(|r| Item {
            detail: Some(format!("{} on the server", r.target)),
            glyph: Glyph::Icon(IconName::X),
            ..Item::new(&format!("Stop Forwarding {}", r.local), Action::StopForward(self.stamp.input, r.clone()))
        })
    }
}

impl Workspace {
    pub(crate) fn open_forward_slot(&self, key: OpenKey) -> OpenSlot {
        open_slot(self.forwards.iter().map(|f| f.open.as_ref().map(OpenForward::key)), key)
    }

    fn manual_slot(&self) -> ManualSlot {
        manual_slot(self.forwards.iter().map(|f| f.open.is_some()))
    }

    /// Ends an automatic forward whose slot a new forward takes. A close
    /// not yet submitted can wait for the next connection.
    pub(crate) fn retire_forward(&mut self, connection: u64, index: usize) {
        let forward = self.forwards.remove(index).tunnel;
        forward.stop_listening();
        self.retired_open_forwards.push(forward);
        self.close_retired_open_forwards(connection);
    }

    pub(crate) fn claim_forward_gate(&self, cx: &mut App) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        crate::updates::idle::interrupt(cx);
        self.forward_gate.clone()
    }

    pub(crate) fn restart_blocked_by_forward(&self) -> bool {
        // A queued start owns the gate even before it acquires the mutex.
        !self.forwards.is_empty()
            || !self.retired_open_forwards.is_empty()
            || std::sync::Arc::strong_count(&self.forward_gate) > 1
    }

    /// The forwards running, for the palette.
    pub fn running_forwards(&self) -> Vec<Running> {
        let (incarnation, connection) = (self.incarnation(), self.forward_connection());
        self.forwards
            .iter()
            .map(|f| &f.tunnel)
            .map(|f| Running {
                incarnation,
                connection,
                block: f.block.clone(),
                local: f.local.to_string(),
                target: f.target.clone(),
            })
            .collect()
    }

    /// Opens the list, then fills in the target pane's ports where the
    /// server can list them.
    pub fn open_forward_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(Mode::Forward, window, cx);
        let target = self.target_block().and_then(|block| {
            let session = self.shown_id().to_owned();
            let connection = self.path_browser_connection(&session, &block)?;
            Some(Target { server: self.endpoint().to_owned(), connection, session, block })
        });
        self.init_forward_picker(Mode::Forward, target, cx);
    }

    pub(crate) fn open_close_forward_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(Mode::ClosePortForward, window, cx);
        self.init_forward_picker(Mode::ClosePortForward, None, cx);
    }

    fn init_forward_picker(&mut self, mode: Mode, target: Option<Target>, cx: &mut Context<Self>) {
        let running = self.running_forwards();
        let Some(p) = self.palette.as_mut().filter(|p| p.mode == mode) else { return };
        let input = p.input.entity_id();
        p.forward = Some(Picker::new(input, target, running));
        p.refilter(cx);
        if mode == Mode::Forward {
            self.refresh_forward_hints(input, cx);
        }
    }

    fn forward_picker(&self) -> Option<&Picker> {
        self.palette.as_ref().filter(|p| matches!(p.mode, Mode::Forward | Mode::ClosePortForward))?.forward.as_ref()
    }

    fn forward_picker_mut(&mut self) -> Option<&mut Picker> {
        self.palette.as_mut().filter(|p| matches!(p.mode, Mode::Forward | Mode::ClosePortForward))?.forward.as_mut()
    }

    fn forward_target_current(&self, target: &Target) -> bool {
        self.endpoint() == target.server
            && self.path_browser_connection(&target.session, &target.block).as_ref() == Some(&target.connection)
    }

    pub(crate) fn forward_hint_destination(&self, stamp: Stamp, listener: &Listener) -> Option<(String, u16)> {
        let picker = self.forward_picker()?;
        (picker.can_choose(stamp, listener) && self.forward_target_current(picker.target.as_ref()?))
            .then(|| (listener.host(), listener.port))
    }

    pub(crate) fn refresh_forward_hints(&mut self, input: EntityId, cx: &mut Context<Self>) {
        let Some(target) = self.forward_picker().filter(|p| p.stamp.input == input).and_then(|p| p.target.as_ref())
        else {
            return;
        };
        if !self.forward_target_current(target) {
            return;
        }
        let Some(ctl) = self.installed_control().cloned() else { return };
        let (tx, rt) = (self.msg_tx.clone(), self.rt.clone());
        self.forward_picker_mut().unwrap().begin(|request, target| {
            rt.spawn(async move {
                let message = match target.scan(&ctl).await {
                    Ok((preview, seq)) if ports::has_stored_scan(&preview) => Msg::PortPreview(request, seq, preview),
                    Ok((reply, seq)) => Msg::PortHints(Scan::Read(request, Some(seq)), PortList::parse(&reply)),
                    Err(list) => Msg::PortHints(Scan::Read(request, None), list),
                };
                let _ = tx.send(message);
            })
        });
        cx.notify();
    }

    fn forward_scan_current(&self, input: EntityId) -> bool {
        self.forward_picker().is_some_and(|p| {
            p.stamp.input == input && p.target.as_ref().is_some_and(|t| self.forward_target_current(t))
        })
    }

    pub(crate) fn receive_forward_preview(&mut self, request: Stamp, seq: u64, preview: Value) {
        if !self.forward_scan_current(request.input) {
            return;
        }
        let Some(ctl) = self.installed_control().cloned() else { return };
        let (tx, rt) = (self.msg_tx.clone(), self.rt.clone());
        self.forward_picker_mut().unwrap().admit(request, seq, preview, |target, preview| {
            rt.spawn(async move {
                let list = target.recover(&ctl, &preview).await;
                let _ = tx.send(Msg::PortHints(Scan::Read(request, Some(seq)), list));
            })
        });
    }

    pub(crate) fn receive_forward_hints(&mut self, scan: Scan, list: PortList) {
        if self.forward_scan_current(scan.input()) {
            self.forward_picker_mut().unwrap().finish(scan, list);
        }
    }

    pub(crate) fn forward_port_event(&mut self, connection: u64, seq: u64, event: &Value) {
        let Some(target) = self.forward_picker().and_then(|p| p.target.as_ref()) else { return };
        let session = &event["payload"];
        let block = &session["event"]["payload"];
        if event["type"] == "session_event"
            && session["session_id"] == target.session
            && session["event"]["type"] == "block_event"
            && block["creator_name"] == "com.superlogical.terminal"
            && block["name"] == "ports_changed"
            && block["block_id"] == target.block
            && connection == target.connection.generation
            && self.forward_target_current(target)
        {
            let preview = &block["payload"];
            let Some(ctl) = self.installed_control().cloned() else { return };
            let (tx, rt) = (self.msg_tx.clone(), self.rt.clone());
            self.forward_picker_mut().unwrap().event(seq, preview, |input, target| {
                let preview = preview.clone();
                rt.spawn(async move {
                    let list = target.recover(&ctl, &preview).await;
                    let _ = tx.send(Msg::PortHints(Scan::Event(input, seq), list));
                })
            });
        }
    }

    pub(crate) fn recover_forward_hints(
        &mut self,
        connection: u64,
        seq: u64,
        session: &str,
        block: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.forward_picker().and_then(|p| p.target.as_ref()) else { return };
        if connection != target.connection.generation
            || session != target.session
            || block != target.block
            || !self.forward_target_current(target)
        {
            return;
        }
        let picker = self.forward_picker_mut().unwrap();
        if picker.dropped(seq) {
            let input = picker.stamp.input;
            self.refresh_forward_hints(input, cx);
        }
    }

    pub(crate) fn sync_forward_picker(&mut self, cx: &App) {
        let Some(picker) = self.forward_picker() else { return };
        let lost = picker.target.as_ref().is_some_and(|t| !self.forward_target_current(t));
        let running = self.running_forwards();
        let picker = self.forward_picker_mut().unwrap();
        if lost {
            picker.invalidate();
        }
        if picker.running != running {
            picker.running = running;
            picker.dirty = true;
        }
        // Apply a burst of snapshots once, before painting. The stamps on
        // already-painted rows stop matching as soon as a snapshot changes.
        if std::mem::take(&mut picker.dirty) {
            self.palette.as_mut().unwrap().refilter_forward(cx);
        }
    }

    pub fn start_forward(&mut self, host: String, port: u16, cx: &mut Context<Self>) {
        let (Some(ctl), Some(connection)) = (self.installed_control().cloned(), self.forward_connection()) else {
            return;
        };
        let (rt, gate) = (self.rt.clone(), self.claim_forward_gate(cx));
        let (server, session, control_id) =
            (self.endpoint().to_owned(), self.shown_id().to_owned(), self.incarnation());
        cx.spawn(async move |this, cx| {
            let _start = gate.lock().await;
            let current = |ws: &Workspace| {
                ws.current_control(connection)
                    && ws.shown_id() == session
                    && ws.endpoint() == server
                    && ws.installed_control().is_some_and(|c| c.client_id == ctl.client_id)
            };
            if !this
                .update(cx, |ws, cx| {
                    if !current(ws) {
                        return false;
                    }
                    if ws.manual_slot() == ManualSlot::Full {
                        ws.toast("Stop a port forward before starting another.", true);
                        cx.notify();
                        return false;
                    }
                    true
                })
                .unwrap_or(false)
            {
                return;
            }
            let (c, server, session) = (ctl.clone(), server.clone(), session.clone());
            let Ok(started) = rt
                .spawn(async move {
                    // The same port here when it's free, so links keep working.
                    tunnel::start(c, connection, server, session, &host, port, port).await
                })
                .await
            else {
                return;
            };
            let mut started = Some(started);
            let _ = this.update(cx, |ws, cx| {
                if let Some(Err(error)) = &started
                    && rex_core::session::create::unconfirmed_create_method(error).is_some()
                {
                    ws.notice_unconfirmed_create(control_id, CreatedThing::PortForward.unconfirmed(error));
                    cx.notify();
                } else if current(ws)
                    && let Some(started) = started.take()
                {
                    ws.forward_started(connection, started, cx);
                }
            });
            if let Some(Ok(f)) = started {
                rt.spawn(async move { f.stop(&ctl).await });
            }
        })
        .detach();
    }

    fn forward_started(&mut self, connection: u64, started: anyhow::Result<tunnel::Forward>, cx: &mut Context<Self>) {
        match started {
            Ok(f) => {
                // The tunnel is live, so nothing can refuse it: the oldest
                // automatic forward gives up its slot now, not before.
                if let ManualSlot::Evict(i) = self.manual_slot() {
                    self.retire_forward(connection, i);
                }
                self.toast(format!("Forwarding localhost:{} to {} on the server", f.local.port(), f.target), false);
                self.forwards.push(Forward { tunnel: f, open: None });
            }
            Err(e) => {
                self.toast(format!("Couldn't forward the port: {}", crate::workspace::creation_error_toast(&e)), true)
            }
        }
        cx.notify();
    }

    pub fn stop_forward(&mut self, block: &str, cx: &mut Context<Self>) {
        let Some(i) = self.forwards.iter().position(|f| f.tunnel.block == block) else { return };
        let f = self.forwards.remove(i).tunnel;
        self.toast(format!("Stopped forwarding localhost:{}", f.local.port()), false);
        if let Some(ctl) = self.installed_control().cloned() {
            self.rt.spawn(async move { f.stop(&ctl).await });
        }
        cx.notify();
    }

    /// Stop accepting on a lost connection, but keep the block IDs for cleanup.
    pub(super) fn suspend_open_forwards(&self) {
        for forward in self.forwards.iter().filter(|f| f.open.is_some()) {
            forward.tunnel.stop_listening();
        }
    }

    pub(super) fn queue_open_forward_cleanup(&mut self) {
        self.retired_open_forwards.extend(
            self.forwards.extract_if(.., |f| f.open.is_some()).map(|f| f.tunnel).inspect(|f| f.stop_listening()),
        );
    }

    /// A dial block can be created just before the request's socket is lost,
    /// before the forward is visible to the window's reconnect handler.
    pub(crate) fn defer_open_forward_cleanup(
        &mut self,
        ctl: &rex_core::control::Control,
        connection: u64,
        forward: &mut Option<tunnel::Forward>,
    ) {
        if self.current_control(connection) || self.installed_control().is_none_or(|c| c.client_id != ctl.client_id) {
            return;
        }
        if let Some(forward) = forward.take() {
            forward.stop_listening();
            self.retired_open_forwards.push(forward);
        }
        if let Some(connection) = self.forward_cleanup_connection {
            self.close_retired_open_forwards(connection);
        }
    }

    pub(super) fn close_retired_open_forwards(&mut self, connection: u64) {
        let Some(ctl) = self.installed_control().cloned().filter(|_| self.current_control(connection)) else { return };
        self.forward_cleanup_connection = Some(connection);
        let mut replies = Vec::new();
        // Queue now, not when a worker is scheduled. Leave entries that we
        // have not submitted for the next connection, never replay a close.
        while ctl.is_up()
            && ctl.connection() == connection
            && let Some(forward) = self.retired_open_forwards.pop()
        {
            replies.push(forward.close_on_connection(&ctl, connection));
        }
        if !replies.is_empty() {
            self.rt.spawn(futures::future::join_all(replies));
        }
    }

    /// Ends every forward, as the window closes or leaves its host.
    pub fn stop_all_forwards(&mut self) {
        let forwards = std::mem::take(&mut self.forwards);
        let retired = std::mem::take(&mut self.retired_open_forwards);
        if let Some(ctl) = self.installed_control().cloned() {
            self.rt.spawn(async move {
                for f in forwards.into_iter().map(|f| f.tunnel).chain(retired) {
                    f.stop(&ctl).await;
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn reuses_the_same_open_destination_even_at_capacity() {
        let mut forwards = [None; MAX_FORWARDS];
        forwards[2] = Some(OpenKey::Link("127.0.0.1", 8080));
        forwards[4] = Some(OpenKey::Link("::1", 8080));
        forwards[6] = Some(OpenKey::SignIn(8080));
        let choose = |key| open_slot(forwards.into_iter(), key);
        assert_eq!(choose(OpenKey::Link("127.0.0.1", 8080)), OpenSlot::Reuse(2));
        assert_eq!(choose(OpenKey::Link("::1", 8080)), OpenSlot::Reuse(4));
        assert_eq!(choose(OpenKey::Link("::1", 8081)), OpenSlot::Replace(2));
        assert_eq!(choose(OpenKey::SignIn(8080)), OpenSlot::Reuse(6));
        assert_eq!(choose(OpenKey::SignIn(8081)), OpenSlot::Replace(2));
    }

    #[::core::prelude::v1::test]
    fn a_link_forward_and_a_sign_in_forward_never_share_a_slot() {
        let link = [Some(OpenKey::Link("localhost", 48642))];
        assert_eq!(open_slot(link.into_iter(), OpenKey::SignIn(48642)), OpenSlot::Create);
        let sign_in = [Some(OpenKey::SignIn(48642))];
        assert_eq!(open_slot(sign_in.into_iter(), OpenKey::Link("localhost", 48642)), OpenSlot::Create);
    }

    #[::core::prelude::v1::test]
    fn only_open_forwards_can_be_replaced_and_oldest_goes_first() {
        let mut forwards = [None; MAX_FORWARDS];
        let choose = |rows: &[Option<OpenKey>]| open_slot(rows.iter().copied(), OpenKey::Link("localhost", 8082));
        assert_eq!(choose(&forwards), OpenSlot::Full);
        forwards[5] = Some(OpenKey::Link("localhost", 8080));
        forwards[8] = Some(OpenKey::SignIn(8081));
        assert_eq!(choose(&forwards[..MAX_FORWARDS - 1]), OpenSlot::Create);
        assert_eq!(choose(&forwards), OpenSlot::Replace(5));
    }

    #[::core::prelude::v1::test]
    fn a_manual_forward_takes_a_free_slot_or_the_oldest_open_one() {
        let choose = |rows: &[bool]| manual_slot(rows.iter().copied());
        let mut forwards = [false; MAX_FORWARDS];
        assert_eq!(choose(&forwards), ManualSlot::Full, "a manual forward is never evicted");
        assert_eq!(choose(&forwards[..MAX_FORWARDS - 1]), ManualSlot::Start);
        forwards[9] = true;
        forwards[3] = true;
        assert_eq!(choose(&forwards), ManualSlot::Evict(3), "the oldest open forward goes first");
        assert_eq!(choose(&forwards[..MAX_FORWARDS - 1]), ManualSlot::Start, "a free slot needs no eviction");
        forwards[3] = false;
        assert_eq!(choose(&forwards), ManualSlot::Evict(9));
    }

    #[::core::prelude::v1::test]
    fn typed_ports_and_hosts() {
        assert_eq!(parse_target("5173"), Some(("127.0.0.1".to_owned(), 5173)));
        assert_eq!(parse_target("db.local:5432"), Some(("db.local".to_owned(), 5432)));
        assert_eq!(parse_target("[::1]:8080"), Some(("::1".to_owned(), 8080)));
        assert_eq!(parse_target("0"), None);
        assert_eq!(parse_target("70000"), None);
        assert_eq!(parse_target("web"), None);
    }
}
