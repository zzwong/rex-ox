//! Manual forwards belong to the TUI's current attachment.

use std::future::pending;

use rex_core::{
    ports,
    tunnel::{self, Forward, PreparedForward},
};
use tokio::task::{AbortHandle, JoinHandle};
use url::{Position, Url};

use crate::ports::{Inventory, Listener};

use super::*;

const CHANGED: &str = "Pane or connection changed; reopen listeners.";

fn dismiss_key(key: KeyEvent) -> bool {
    matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))
        || key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

pub(super) struct Picker {
    id: u64,
    connection: u64,
    session: String,
    block: Option<String>,
    inventory: Option<Inventory>,
    scan: Option<AbortHandle>,
    selected: usize,
    forwards: bool,
    rows: u64,
    message: Option<String>,
}

#[derive(Default)]
pub(super) struct Forwarding {
    next_picker: u64,
    preparing: Option<(u64, AbortHandle)>,
    starting: Option<Starting>,
    active: Vec<ActiveForward>,
    retired: Vec<(u64, Forward)>,
    cleaning: JoinSet<()>,
}

struct ActiveForward {
    tunnel: Forward,
    url: Option<Url>,
}

struct Starting {
    picker: u64,
    connection: u64,
    task: JoinHandle<Result<Forward>>,
}

type Prepared = Result<(PreparedForward, Listener, u64), String>;

pub(super) enum Reply {
    Inventory { picker: u64, result: Result<Value> },
    Prepared { picker: u64, result: Prepared },
    Stopped { connection: u64, local: std::net::SocketAddr, result: Result<()> },
}

impl Forwarding {
    pub(super) async fn next(&mut self) -> Result<Forward> {
        match &mut self.starting {
            Some(starting) => (&mut starting.task).await?,
            None => pending().await,
        }
    }

    pub(super) fn reap_cleanup(&mut self) {
        while self.cleaning.try_join_next().is_some() {}
    }
}

async fn read_listeners(ctl: &Control, connection: u64, session: &str, block: &str) -> Result<Value> {
    Ok(ports::read(ctl, connection, session, block).await?.0)
}

async fn prepare(ctl: &Control, connection: u64, session: &str, block: &str, row: Listener) -> Prepared {
    let prepared = tunnel::prepare_forward(ctl, connection, row.port)
        .await
        .map_err(|error| error.to_string().replace(char::is_control, " "))?;
    let fresh = read_listeners(ctl, connection, session, block)
        .await
        .map_err(|_| "Could not check the selected listener.".to_owned())?;
    let fresh = Inventory::parse(&fresh);
    if !fresh.listeners.iter().any(|other| row.same_listener(other)) {
        return Err(if fresh.complete {
            "Listener changed. Reopen listeners to refresh."
        } else {
            "Listener list may be incomplete. Reopen listeners to refresh."
        }
        .into());
    }
    let view = session::confirmed_pane_view(ctl, connection, session, block)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| CHANGED.to_owned())?;
    Ok((prepared, row, SessionView::of(&view).revision()))
}

impl App {
    pub(super) fn open_ports(&mut self, context: CommandContext) {
        let Some(connection) = context.connection.filter(|&c| self.accepts(c) && self.display.displayed() == Some(c))
        else {
            self.connection_changed();
            return;
        };
        self.show_ports(connection, false);
    }

    fn show_ports(&mut self, connection: u64, forwards: bool) {
        let block = self.focused_block();
        let session = self.attachment.session().to_owned();
        self.forwarding.next_picker = self.forwarding.next_picker.wrapping_add(1);
        let id = self.forwarding.next_picker;
        self.show_overlay(Overlay::Ports(Picker {
            id,
            connection,
            session: session.clone(),
            block: block.clone(),
            inventory: None,
            scan: None,
            selected: 0,
            forwards,
            rows: 0,
            message: None,
        }));
        if let Some(block) = block {
            let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
            let task = self.tasks.spawn(async move {
                let result = read_listeners(&ctl, connection, &session, &block).await;
                let _ = tx.send(AppMsg::Ports(Reply::Inventory { picker: id, result }));
            });
            if let Some(Overlay::Ports(picker)) = &mut self.overlay {
                picker.scan = Some(task);
            }
        }
    }

    fn ports_current(&self, picker: &Picker) -> bool {
        self.accepts(picker.connection)
            && self.attachment.accepted_on(picker.connection)
            && picker.session == self.attachment.session()
            && self.focused_block() == picker.block
    }

    pub(super) fn check_ports(&mut self) {
        if matches!(&self.overlay, Some(Overlay::Ports(picker)) if !self.ports_current(picker)) {
            self.cancel_forward_preparation();
            self.overlay = None;
            self.status = Some(CHANGED.into());
            self.dirty = true;
        }
    }

    pub(super) fn ports_key(&mut self, mut picker: Picker, k: KeyEvent, received: InputTarget) {
        if dismiss_key(k) {
            // A preparation may be discarded. A submitted create must be heard
            // out so its acknowledged block can be closed.
            self.cancel_forward_preparation();
            return;
        }
        match k.code {
            KeyCode::Tab => picker.show_forwards(!picker.forwards),
            KeyCode::Up | KeyCode::Char('k') => picker.select(picker.selected.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => {
                picker.select((picker.selected + 1).min(picker.len(&self.forwarding.active).saturating_sub(1)));
            }
            KeyCode::Enter | KeyCode::Char('c')
                if k.kind == KeyEventKind::Press
                    && k.modifiers.is_empty()
                    && received == picker.input_target()
                    && self.display.target() == received
                    && self.ports_current(&picker) =>
            {
                match (k.code, picker.forwards) {
                    (KeyCode::Enter, true) => self.stop_selected_forward(&mut picker),
                    (KeyCode::Enter, false) => self.prepare_selected_forward(&mut picker),
                    (KeyCode::Char('c'), true) => self.copy_forward_url(&mut picker),
                    _ => {}
                }
            }
            _ => {}
        }
        self.overlay = Some(Overlay::Ports(picker));
    }

    fn prepare_selected_forward(&mut self, picker: &mut Picker) {
        let Some(block) = picker.block.clone() else { return };
        let Some(row) = picker.inventory.as_ref().and_then(|i| i.listeners.get(picker.selected)).cloned() else {
            return;
        };
        if self.forwarding.preparing.is_some() || self.forwarding.starting.is_some() {
            picker.message = Some("Waiting for the forward request…".into());
            return;
        }
        let (id, connection, session) = (picker.id, picker.connection, picker.session.clone());
        picker.message = Some("Checking the selected listener…".into());
        let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
        let task = self.tasks.spawn(async move {
            let result = prepare(&ctl, connection, &session, &block, row).await;
            let _ = tx.send(AppMsg::Ports(Reply::Prepared { picker: id, result }));
        });
        self.forwarding.preparing = Some((id, task));
    }

    pub(super) fn on_ports(&mut self, reply: Reply) {
        match reply {
            Reply::Inventory { picker, result } => {
                self.update_ports(picker, |_, view| {
                    view.scan = None;
                    view.inventory = Some(match result {
                        Ok(value) => Inventory::parse(&value),
                        Err(_) => Inventory::failed(),
                    });
                    if !view.forwards {
                        view.rows_changed();
                    }
                });
            }
            Reply::Prepared { picker, result } => {
                if self.forwarding.preparing.take_if(|(id, _)| *id == picker).is_none() {
                    return;
                }
                self.update_ports(picker, |app, view| match result {
                    Ok((prepared, row, revision)) if !app.attachment.newer_announced(&view.session, revision) => {
                        let (ctl, server) = (app.attachment.control().clone(), app.attachment.endpoint().to_owned());
                        let (connection, session) = (view.connection, view.session.clone());
                        let task = tokio::spawn(async move {
                            tunnel::start_pinned(&ctl, connection, &server, &session, (row.host(), row.port), prepared)
                                .await
                        });
                        app.forwarding.starting = Some(Starting { picker, connection, task });
                        view.message = Some("Starting forward…".into());
                    }
                    Ok(_) => view.message = Some(CHANGED.into()),
                    Err(error) => view.message = Some(error),
                });
            }
            Reply::Stopped { connection, local, result } => {
                if self.accepts(connection) && result.is_err() {
                    self.status = Some(format!("Closed {local} here. Rex did not confirm cleanup."));
                }
            }
        }
    }

    fn update_ports(&mut self, id: u64, update: impl FnOnce(&mut Self, &mut Picker)) -> bool {
        if !matches!(&self.overlay, Some(Overlay::Ports(picker)) if picker.id == id && self.ports_current(picker)) {
            return false;
        }
        let Some(Overlay::Ports(mut picker)) = self.overlay.take() else { unreachable!() };
        update(self, &mut picker);
        self.overlay = Some(Overlay::Ports(picker));
        true
    }

    pub(super) fn forward_started(&mut self, result: Result<Forward>) {
        let Starting { picker, connection, .. } = self.forwarding.starting.take().unwrap();
        match result {
            Ok(forward) => {
                let mut forward = Some(forward);
                self.update_ports(picker, |app, view| {
                    let mut forward = forward.take().unwrap();
                    forward.activate();
                    app.forwarding.active.push(ActiveForward { tunnel: forward, url: None });
                    view.show_forwards(true);
                    view.selected = app.forwarding.active.len() - 1;
                });
                if let Some(forward) = forward {
                    self.retire_forward(connection, forward);
                    self.clean_retired_forwards();
                }
            }
            Err(error) => {
                let message = if is_create_unconfirmed(&error) {
                    "Forward unconfirmed. No local listener was kept.".into()
                } else {
                    format!("Could not forward: {error:#}").replace(char::is_control, " ")
                };
                if !self.update_ports(picker, |_, view| view.message = Some(message.clone()))
                    && is_create_unconfirmed(&error)
                {
                    self.status = Some(message);
                }
            }
        }
        self.dirty = true;
    }

    pub(super) fn show_open_forward(&mut self, connection: u64, mut forward: Forward, mut url: Url) {
        url.set_host(Some("127.0.0.1")).expect("valid loopback URL host");
        url.set_port(Some(forward.local.port())).expect("HTTP(S) URLs accept a port");
        forward.activate();
        self.forwarding.active.push(ActiveForward { tunnel: forward, url: Some(url) });
        if let Some(Overlay::Ports(picker)) = &mut self.overlay {
            picker.rows_changed();
        } else if self.overlay.is_none() && self.drag.is_none() && self.copy_mode.is_none() {
            self.show_ports(connection, true);
            if let Some(Overlay::Ports(picker)) = &mut self.overlay {
                picker.selected = self.forwarding.active.len() - 1;
            }
        }
        self.status = if matches!(&self.overlay, Some(Overlay::Ports(picker)) if picker.forwards) {
            None
        } else {
            Some(format!("URL forward ready · {} then Tab", self.bindings.shortcut(Command::Listeners)))
        };
        self.dirty = true;
    }

    fn copy_forward_url(&mut self, picker: &mut Picker) {
        let Some(url) = self.forwarding.active.get(picker.selected).and_then(|forward| forward.url.as_ref()) else {
            return;
        };
        picker.message = Some(if host::copy_to_outer_clipboard(url.as_str()).is_err() {
            "Could not send the URL to the outer terminal.".into()
        } else {
            self.clipboard.cancel();
            "Forwarded URL sent to the outer terminal clipboard.".into()
        });
    }

    fn stop_selected_forward(&mut self, picker: &mut Picker) {
        if picker.selected >= self.forwarding.active.len() {
            return;
        }
        let forward = self.forwarding.active.remove(picker.selected).tunnel;
        picker.rows_changed();
        picker.selected = picker.selected.min(self.forwarding.active.len().saturating_sub(1));
        let connection = picker.connection;
        let local = forward.local;
        picker.message = Some(format!("Stopped {local}"));
        let reply = forward.close_on_connection(self.attachment.control(), connection);
        let tx = self.msg_tx.clone();
        self.forwarding.cleaning.spawn(async move {
            let _ = tx.send(AppMsg::Ports(Reply::Stopped { connection, local, result: reply.await }));
        });
    }

    pub(super) fn forward_blocks(&self, session: &str) -> Vec<String> {
        self.forwarding
            .active
            .iter()
            .filter(|f| f.tunnel.session() == session)
            .map(|f| f.tunnel.block.clone())
            .collect()
    }

    pub(super) fn forward_block_closed(&mut self, block: &str) {
        self.open_tunnel_block_closed(block);
        if let Some(index) = self.forwarding.active.iter().position(|f| f.tunnel.block == block) {
            self.forwarding.active.remove(index);
            if let Some(Overlay::Ports(picker)) = &mut self.overlay
                && picker.forwards
            {
                picker.rows_changed();
                picker.selected = picker.selected.min(self.forwarding.active.len().saturating_sub(1));
                picker.message = Some("Rex closed a forward.".into());
            }
            self.dirty = true;
        }
    }

    pub(super) fn retire_forward(&mut self, connection: u64, forward: Forward) {
        forward.stop_listening();
        self.forwarding.retired.push((connection, forward));
    }

    pub(super) fn retire_active_forwards(&mut self) {
        self.cancel_forward_preparation();
        for forward in std::mem::take(&mut self.forwarding.active) {
            self.retire_forward(self.attachment.generation(), forward.tunnel);
        }
    }

    fn cancel_forward_preparation(&mut self) {
        if let Some((_, task)) = self.forwarding.preparing.take() {
            task.abort();
        }
    }

    pub(super) fn clean_retired_forwards(&mut self) {
        if !self.attachment.control().is_up() {
            return;
        }
        let connection = self.attachment.control().connection();
        for (original, forward) in std::mem::take(&mut self.forwarding.retired) {
            // The address might now name a different Rex server. A continuous
            // client resume is required before sending the old block ID.
            if self.attachment.control().same_client_on_connection(original, connection) {
                let reply = forward.close_on_connection(self.attachment.control(), connection);
                self.forwarding.cleaning.spawn(async move {
                    let _ = reply.await;
                });
            }
        }
    }

    pub(super) async fn close_forwards(&mut self) {
        self.retire_active_forwards();
        self.clean_retired_forwards();
        self.close_open_tunnel().await;
        if let Some(Starting { connection, task, .. }) = self.forwarding.starting.take()
            && let Ok(Ok(forward)) = task.await
        {
            self.retire_forward(connection, forward);
        }
        self.clean_retired_forwards();
        while self.forwarding.cleaning.join_next().await.is_some() {}
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        if let Some(task) = self.scan.take() {
            task.abort();
        }
    }
}

impl Picker {
    fn select(&mut self, row: usize) {
        if self.forwards && row != self.selected {
            self.rows_changed();
        }
        self.selected = row;
    }

    fn show_forwards(&mut self, forwards: bool) {
        self.forwards = forwards;
        self.selected = 0;
        self.message = None;
        self.rows_changed();
    }

    fn rows_changed(&mut self) {
        self.rows = self.rows.wrapping_add(1);
    }

    fn len(&self, active: &[ActiveForward]) -> usize {
        if self.forwards { active.len() } else { self.inventory.as_ref().map_or(0, |i| i.listeners.len()) }
    }

    pub(super) fn input_target(&self) -> InputTarget {
        InputTarget::Ports { connection: self.connection, picker: self.id, rows: self.rows }
    }

    pub(super) fn accepts_input(&self, received: &Received) -> bool {
        let target = self.input_target();
        target == received.target
            || target.same_ports_picker(received.target)
                && matches!(&received.input, Input::Key(k, _) if dismiss_key(*k))
    }

    pub(super) fn draw(&self, frame: &mut Frame, area: Rect, forwarding: &Forwarding) -> bool {
        let active = &forwarding.active;
        let w = area.w.min(72);
        let len = self.len(active);
        let reserved = if self.forwards { 5 } else { 3 };
        let h = (usize::from(area.h).min(len.max(1) + reserved)) as u16;
        if w < 10 || h < reserved as u16 {
            return false;
        }
        let r = Rect { x: area.x + (area.w - w) / 2, y: area.y + (area.h - h) / 3, w, h };
        let bg = ui::picker_box(frame, r, if self.forwards { "local forwards" } else { "listeners" });
        frame.cursor = None;
        let muted = Cell { fg: Color::Grey, bg, ..Cell::default() };
        let hint = if self.forwards {
            if active.get(self.selected).is_some_and(|forward| forward.url.is_some()) {
                " ↑↓ select · c copy URL · enter stop · tab listeners · esc close "
            } else {
                " ↑↓ select · enter stop · tab listeners · esc close "
            }
        } else {
            " ↑↓ select · enter forward · tab forwards · esc close "
        };
        frame.put_clipped(r.x + 2, r.y + h - 1, w - 4, hint, &muted);
        if self.forwards {
            frame.put_clipped(r.x + 1, r.y + h - 4, w - 2, "Use the endpoint on the machine running rex-tui.", &muted);
            frame.put_clipped(
                r.x + 1,
                r.y + h - 3,
                w - 2,
                "An outer SSH client needs a separate SSH forward to reach it.",
                &muted,
            );
        }
        let compact = !self.forwards && h == 3;
        let visible = if compact { 1 } else { usize::from(h) - reserved };
        let start = self.selected.saturating_sub(visible.saturating_sub(1));
        let forwards = if self.forwards { active.as_slice() } else { &[] };
        let listeners = self.inventory.as_ref().filter(|_| !self.forwards).map_or(&[][..], |i| &i.listeners);
        let lines = forwards
            .iter()
            .map(|forward| {
                let local = forward
                    .url
                    .as_ref()
                    .map_or_else(|| forward.tunnel.local.to_string(), |url| url[..Position::BeforePath].to_owned());
                format!(" {local} → {} on Rex", forward.tunnel.target)
            })
            .chain(listeners.iter().map(|row| {
                let address =
                    if row.address.contains(':') { format!("[{}]", row.address) } else { row.address.clone() };
                format!(" {address}:{}  {}", row.port, row.program.as_deref().unwrap_or_default())
            }));
        for (i, line) in lines.enumerate().skip(start).take(visible) {
            let (fg, bg) = if i == self.selected { (Color::Black, Color::Cyan) } else { (Color::White, bg) };
            frame.put_clipped(r.x + 1, r.y + 1 + (i - start) as u16, w - 2, &line, &Cell { fg, bg, ..Cell::default() });
        }
        let message = self.message.as_deref().or_else(|| {
            if self.forwards {
                active.is_empty().then_some("No local forwards.")
            } else {
                self.inventory.as_ref().map_or_else(
                    || Some(if self.block.is_some() { "Reading listeners…" } else { "No focused pane." }),
                    |i| i.message,
                )
            }
        });
        if let Some(message) = message {
            if compact && len > 0 {
                frame.put_clipped(r.x + 2, r.y + h - 1, w - 4, message, &muted);
            } else {
                frame.put_clipped(r.x + 1, r.y + h - 2, w - 2, message, &muted);
            }
        }
        visible > 0 && w >= 24
    }
}

#[cfg(test)]
mod tests;
