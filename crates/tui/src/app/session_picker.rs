//! View-only discovery and exact navigation for the host's workspace picker.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use anyhow::{Result, ensure};
use crossterm::{event::KeyCode, style::Color};
use rex_core::{
    control::{
        Control, Event,
        dropped::{DroppedState, SnapshotRecovery, TerminalState},
    },
    program::Process,
    session::{self, SessionEntry, SessionList},
    view::{Announced, SessionView},
};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use crate::{
    frame::{Cell, Frame},
    layout::Rect,
    ui,
};

const READ_WITHIN: Duration = Duration::from_secs(2);
const PROCESS_READS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub session: String,
    location: Location,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Location {
    Session,
    Window(String),
    Pane { window: String, block: String },
}

impl Target {
    fn session(id: &str) -> Self {
        Self { session: id.into(), location: Location::Session }
    }

    fn id(&self) -> &str {
        match &self.location {
            Location::Session => &self.session,
            Location::Window(window) => window,
            Location::Pane { block, .. } => block,
        }
    }

    fn kind(&self) -> &str {
        match self.location {
            Location::Session => "Session",
            Location::Window(_) => "Window",
            Location::Pane { .. } => "Pane",
        }
    }

    fn in_view(&self, view: SessionView<'_>, focused: bool) -> bool {
        if view.session_id() != Some(self.session.as_str()) {
            return false;
        }
        let window = match &self.location {
            Location::Session => return true,
            Location::Window(window) | Location::Pane { window, .. } => window,
        };
        view.window(window).is_some_and(|w| {
            (!focused || view.active_window_id() == Some(window))
                && match &self.location {
                    Location::Pane { block, .. } => {
                        w.blocks().any(|b| b.id() == Some(block)) && (!focused || w.focused_block_id() == Some(block))
                    }
                    _ => true,
                }
        })
    }

    pub(super) async fn preflight(&self, ctl: &Control, connection: u64, revision: u64) -> Result<Value> {
        let view = session::read_exact_host_view(ctl, connection, &self.session).await?;
        let exact = SessionView::of(&view);
        ensure!(exact.revision() >= revision && self.in_view(exact, false), "target is gone");
        Ok(view)
    }

    async fn focus(&self, ctl: &Control, connection: u64, attached: &Value, revision: u64) -> Result<Value> {
        let attached_view = SessionView::of(attached);
        ensure!(attached_view.revision() >= revision && self.in_view(attached_view, false), "target is gone");
        match &self.location {
            Location::Session => {}
            Location::Window(window) => {
                ctl.call_on_connection(
                    connection,
                    "session.focus_window",
                    json!({"session_id": self.session, "window_id": window}),
                )
                .await?;
            }
            Location::Pane { block, .. } => {
                ensure!(
                    session::select_attached_pane(ctl, connection, &self.session, block, attached).await?,
                    "target is gone"
                );
            }
        }
        let view = session::read_exact_host_view(ctl, connection, &self.session).await?;
        ensure!(
            SessionView::of(&view).revision() >= attached_view.revision() && self.in_view(SessionView::of(&view), true),
            "target was not focused"
        );
        Ok(view)
    }
}

pub(super) struct Choice {
    pub target: Target,
    revision: u64,
    reader: Option<Arc<Reader>>,
}

impl Choice {
    pub async fn open(self, ctl: &Control, connection: u64, attach: bool) -> Result<Value> {
        // A session ID can be attached directly. Panes and windows must still
        // belong to the exact session and parent window shown in the search.
        let fresh = if attach && self.target.location == Location::Session {
            None
        } else {
            let (read, at) = match (&self.reader, attach) {
                (Some(reader), true) => (&reader.ctl, reader.connection),
                _ => (ctl, connection),
            };
            Some(
                self.target
                    .preflight(read, at, self.revision)
                    .await
                    .map_err(|_| anyhow::anyhow!("target unavailable"))?,
            )
        };
        let revision = fresh.as_ref().map_or(self.revision, |view| SessionView::of(view).revision());
        let view = if attach {
            session::attach_on_connection(ctl, connection, &self.target.session).await?
        } else {
            fresh.expect("an attached target has a preflight view")
        };
        // Only an unanswered attach can join after attachment reconciliation.
        self.target
            .focus(ctl, connection, &view, revision)
            .await
            .map_err(|_| anyhow::anyhow!("target focus unconfirmed"))
    }
}

struct Reader {
    ctl: Control,
    connection: u64,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.ctl.close();
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Row {
    target: Target,
    title: String,
    parent: String,
    program: String,
    search: String,
}

impl Row {
    fn new(target: Target, title: String, parent: String) -> Self {
        let search = format!("{} {title} {parent} {}", target.kind(), target.id()).to_lowercase();
        Self { target, title, parent, program: String::new(), search }
    }

    fn session(entry: &SessionEntry) -> Self {
        Self::new(Target::session(&entry.id), label(Some(&entry.label), "Untitled"), String::new())
    }

    fn matches(&self, terms: &[&str]) -> bool {
        terms.iter().all(|term| self.search.contains(term))
    }
}

fn label(text: Option<&str>, fallback: &str) -> String {
    text.filter(|s| !s.trim().is_empty()).unwrap_or(fallback).replace(char::is_control, " ")
}

fn short(id: &str) -> &str {
    id.get(id.len().saturating_sub(8)..).unwrap_or(id)
}

struct Catalog {
    revision: u64,
    watermark: u64,
    rows: Vec<Row>,
    terminals: Vec<String>,
}

impl Catalog {
    fn new(entry: &SessionEntry, view: SessionView<'_>) -> Self {
        let mut rows = Vec::new();
        let mut terminals = Vec::new();
        let session = &entry.id;
        let session_label = label(Some(&entry.label), "Untitled");
        for window in view.windows() {
            let Some(id) = window.id() else { continue };
            let title = label(window.raw()["label"].as_str(), "Untitled");
            let target = Target { session: session.clone(), location: Location::Window(id.into()) };
            let parent = format!("{session_label} / {title}");
            rows.push(Row::new(target, title, session_label.clone()));
            for block in window.blocks() {
                let Some(block_id) = block.id() else { continue };
                let target = Target {
                    session: session.clone(),
                    location: Location::Pane { window: id.into(), block: block_id.into() },
                };
                let terminal = session::is_terminal(block.raw());
                if terminal {
                    terminals.push(block_id.into());
                }
                let name = label(block.raw()["label"].as_str(), if terminal { "Terminal" } else { "Untitled" });
                rows.push(Row::new(target, name, parent.clone()));
            }
        }
        Self { revision: view.revision(), watermark: 0, rows, terminals }
    }

    fn add_programs(&mut self, programs: &mut HashMap<String, Vec<String>>) {
        for row in &mut self.rows {
            if let Location::Pane { block, .. } = &row.target.location
                && let Some(names) = programs.remove(block)
                && let Some(name) = names.first()
            {
                row.search.push(' ');
                row.search.push_str(&names.join(" ").to_lowercase());
                row.program.clone_from(name);
            }
        }
    }
}

type ListReply = oneshot::Receiver<Result<(Vec<SessionEntry>, Option<Observed>)>>;
type InventoryReply = oneshot::Receiver<Result<(Vec<SessionEntry>, u64)>>;

struct Observed {
    reader: Arc<Reader>,
    inventory: Inventory,
}

enum InventoryStatus {
    Unchanged,
    Updated(Vec<SessionEntry>),
    Disconnected,
}

struct Inventory {
    connection: u64,
    events: mpsc::UnboundedReceiver<Event>,
    list: SessionList,
    repair: SnapshotRecovery,
    pending_list: Option<InventoryReply>,
    searchable: HashSet<String>,
    announced: Announced,
    view_repairs: HashMap<String, SnapshotRecovery>,
}

impl Inventory {
    fn new(connection: u64, events: mpsc::UnboundedReceiver<Event>, sessions: Vec<SessionEntry>, seq: u64) -> Self {
        let searchable = sessions.iter().map(|entry| entry.id.clone()).collect();
        let mut list = SessionList::default();
        list.load(sessions, seq, list.epoch());
        Self {
            connection,
            events,
            list,
            searchable,
            announced: Announced::default(),
            repair: SnapshotRecovery::new(seq),
            pending_list: None,
            view_repairs: HashMap::new(),
        }
    }

    fn poll(&mut self) -> InventoryStatus {
        let mut changed = false;
        loop {
            let (connection, seq, event) = match self.events.try_recv() {
                Ok(Event::Server { connection, seq, event, .. }) => (connection, seq, event),
                Ok(Event::Lost(_) | Event::Back { .. } | Event::Gone(_))
                | Err(mpsc::error::TryRecvError::Disconnected) => return InventoryStatus::Disconnected,
                Err(mpsc::error::TryRecvError::Empty) => break,
            };
            if connection != self.connection {
                continue;
            }
            self.repair.note_session_list(seq, &event);
            changed |= self.list.apply(seq, &event);
            let payload = &event["payload"];
            if let Some(
                DroppedState::View(id)
                | DroppedState::SessionLabel(id)
                | DroppedState::Terminal { session: id, field: TerminalState::Process, .. },
            ) = DroppedState::from_event(&event)
                && self.searchable.contains(id)
            {
                self.view_repairs.entry(id.to_owned()).or_default().invalidate(seq);
            }
            if let Some(id) = payload["session_id"].as_str()
                && (event["type"] == "session_destroyed"
                    || (event["type"] == "session_event"
                        && matches!(
                            payload["event"]["type"].as_str(),
                            Some(
                                "session_view_changed"
                                    | "window_label_changed"
                                    | "session_label_changed"
                                    | "block_closed"
                            )
                        )))
                && let Some(repair) = self.view_repairs.get_mut(id)
            {
                repair.invalidate(seq);
            } else if let Some(id) = payload["session_id"].as_str()
                && payload["event"]["type"] == "block_event"
                && payload["event"]["payload"]["name"] == "process_changed"
                && let Some(read) = self.view_repairs.get_mut(id).filter(|read| read.is_reading())
            {
                read.observe(seq);
            }
            match event["type"].as_str() {
                Some("session_event") if payload["event"]["type"] == "session_view_changed" => {
                    if let Some(id) = payload["session_id"].as_str()
                        && let Some(revision) = payload["event"]["payload"]["revision"].as_u64()
                    {
                        self.announced.note(id, revision);
                    }
                }
                _ => {}
            }
        }
        if let Some(reply) = &mut self.pending_list {
            let read = match reply.try_recv() {
                Ok(result) => Some(result.ok()),
                Err(oneshot::error::TryRecvError::Closed) => Some(None),
                Err(oneshot::error::TryRecvError::Empty) => None,
            };
            if let Some(read) = read {
                self.pending_list = None;
                if self.repair.finish(read.as_ref().map(|(_, seq)| *seq))
                    && let Some((sessions, seq)) = read
                {
                    changed |= self.list.load(sessions, seq, self.list.epoch());
                }
            }
        }
        if changed { InventoryStatus::Updated(self.list.entries.clone()) } else { InventoryStatus::Unchanged }
    }

    fn repair(&mut self, reader: &Reader) {
        if !self.repair.begin() {
            return;
        }
        let (ctl, connection) = (reader.ctl.clone(), reader.connection);
        let (mut tx, rx) = oneshot::channel();
        self.pending_list = Some(rx);
        tokio::spawn(async move {
            let read = session::list_sessions_on_connection(&ctl, connection);
            tokio::select! {
                _ = tx.closed() => {},
                result = read => { let _ = tx.send(result); }
            }
        });
    }
}

pub(super) struct Picker {
    pub id: u64,
    pub connection: u64,
    list_reply: Option<ListReply>,
    observed: Option<Observed>,
    list_failed: bool,
    inventory_disconnected: bool,
    sessions: Vec<SessionEntry>,
    session_rows: Vec<Row>,
    deleted: HashSet<String>,
    search: Option<Search>,
    selected: Option<Target>,
    painted: Option<Target>,
    pub paint: u64,
    visible: bool,
}

impl Picker {
    pub fn new(id: u64, connection: u64) -> Self {
        Self {
            id,
            connection,
            list_reply: None,
            observed: None,
            list_failed: false,
            inventory_disconnected: false,
            sessions: Vec::new(),
            session_rows: Vec::new(),
            deleted: HashSet::new(),
            search: None,
            selected: None,
            painted: None,
            paint: 1,
            visible: false,
        }
    }

    pub fn load(&mut self, ctl: Control, server: String) {
        let (mut tx, rx) = oneshot::channel();
        let connection = self.connection;
        tokio::spawn(async move {
            let list = async {
                let open = tokio::time::timeout(READ_WITHIN, async {
                    let (ctl, events) = Control::connect_session_picker_observer(&server).await?;
                    let reader = Arc::new(Reader { connection: ctl.connection(), ctl });
                    let (sessions, seq) = session::bootstrap_on_connection(&reader.ctl, reader.connection).await?;
                    let inventory = Inventory::new(reader.connection, events, sessions.clone(), seq);
                    let observed = Observed { reader, inventory };
                    Ok::<_, anyhow::Error>((sessions, Some(observed)))
                })
                .await;
                if let Ok(Ok(observed)) = open {
                    return Ok(observed);
                }
                let (sessions, _) = session::list_sessions_on_connection(&ctl, connection).await?;
                Ok((sessions, None))
            };
            tokio::select! {
                _ = tx.closed() => {},
                list = list => { let _ = tx.send(list); }
            }
        });
        self.list_reply = Some(rx);
    }

    pub fn set_sessions(&mut self, mut sessions: Vec<SessionEntry>, current: &str) {
        sessions.retain(|entry| !self.deleted.contains(&entry.id));
        if let Some(search) = &mut self.search {
            search.catalogs.retain(|id, _| sessions.iter().any(|entry| &entry.id == id));
        }
        self.session_rows = sessions.iter().map(Row::session).collect();
        self.sessions = sessions;
        if self.search.is_none() && self.selected.is_none() {
            self.selected = self
                .session_rows
                .iter()
                .find(|row| row.target.session == current)
                .or(self.session_rows.first())
                .map(|row| row.target.clone());
        }
        self.unpaint();
    }

    pub fn remove_session(&mut self, id: &str) -> bool {
        self.deleted.insert(id.into());
        self.sessions.retain(|entry| entry.id != id);
        if let Some(search) = &mut self.search {
            search.catalogs.remove(id);
        }
        let before = self.session_rows.len();
        self.session_rows.retain(|row| row.target.session != id);
        let removed = self.session_rows.len() != before;
        if removed {
            self.unpaint();
        }
        removed
    }

    pub fn searching(&self) -> bool {
        self.search.is_some()
    }

    pub fn start_search(&mut self) {
        self.search = Some(Search::default());
        self.unpaint();
    }

    pub fn stop_search(&mut self, current: &str) {
        self.search = None;
        if let Some(observed) = &mut self.observed {
            for read in observed.inventory.view_repairs.values_mut() {
                read.cancel();
            }
        }
        self.selected = self
            .session_rows
            .iter()
            .find(|row| row.target.session == current)
            .or(self.session_rows.first())
            .map(|row| row.target.clone());
        self.unpaint();
    }

    pub fn paste(&mut self, text: &str) {
        self.insert(text.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|c| !c.is_control()));
    }

    pub(super) fn insert(&mut self, text: impl Iterator<Item = char>) {
        let Some(search) = &mut self.search else { return };
        let remaining = 256_usize.saturating_sub(search.query.chars().count());
        search.query.extend(text.take(remaining));
        self.selected = None;
        self.painted = None;
    }

    pub fn backspace(&mut self) {
        if let Some(search) = &mut self.search
            && let Some((i, _)) = search.query.grapheme_indices(true).next_back()
        {
            search.query.truncate(i);
            self.selected = None;
            self.painted = None;
        }
    }

    pub fn move_selection(&mut self, key: KeyCode) {
        let rows = self.rows();
        let at = rows.iter().position(|row| Some(&row.target) == self.selected.as_ref());
        let last = rows.len().saturating_sub(1);
        let next = match key {
            KeyCode::Up => at.map_or(0, |i| i.saturating_sub(1)),
            KeyCode::Down => at.map_or(0, |i| (i + 1).min(last)),
            KeyCode::End => last,
            _ => 0,
        };
        self.selected = rows.get(next).map(|row| row.target.clone());
        self.painted = None;
    }

    pub fn chosen(&self) -> Option<Choice> {
        let target = self.painted.as_ref()?;
        self.rows().into_iter().find(|row| row.target == *target)?;
        let revision = self.search.as_ref().and_then(|s| s.catalogs.get(&target.session)).map_or(0, |v| v.revision);
        let reader = self
            .observed
            .as_ref()
            .filter(|_| target.location != Location::Session)
            .map(|observed| observed.reader.clone());
        Some(Choice { target: target.clone(), revision, reader })
    }

    pub fn unpaint(&mut self) {
        self.painted = None;
        self.visible = false;
        self.paint += 1;
    }

    pub fn numbered(&self, index: usize) -> Option<String> {
        self.visible().then(|| self.sessions.get(index).map(|entry| entry.id.clone())).flatten()
    }

    pub fn visible(&self) -> bool {
        self.visible && !self.inventory_disconnected
    }

    fn rows(&self) -> Vec<&Row> {
        let Some(search) = &self.search else { return self.session_rows.iter().collect() };
        let lower = search.query.to_lowercase();
        let terms: Vec<_> = lower.split_whitespace().collect();
        self.session_rows
            .iter()
            .flat_map(|row| std::iter::once(row).chain(search.catalog_rows(&row.target.session).iter()))
            .filter(|row| row.matches(&terms))
            .collect()
    }

    pub(super) fn decorate_current(
        &mut self,
        current: &str,
        names: Option<(u64, HashMap<String, String>)>,
        catalog_changed: bool,
    ) -> bool {
        let Some(search) = &mut self.search else { return false };
        if !catalog_changed
            && let Some((revision, names)) = &names
            && search
                .local
                .as_ref()
                .is_some_and(|l| l.session == current && l.revision == *revision && l.names == *names)
        {
            return false;
        }
        let next = names.and_then(|(revision, names)| {
            let catalog = search.catalogs.get(current).filter(|c| c.revision == revision)?;
            let entry = self.sessions.iter().find(|s| s.id == current)?;
            let session_label = label(Some(&entry.label), "Untitled");
            let mut rows = catalog.rows.clone();
            for row in &mut rows {
                let window = match &row.target.location {
                    Location::Window(window) | Location::Pane { window, .. } => window,
                    Location::Session => continue,
                };
                let Some(title) = names.get(window) else { continue };
                row.search.push(' ');
                row.search.push_str(&title.to_lowercase());
                match row.target.location {
                    Location::Window(_) => row.title.clone_from(title),
                    Location::Pane { .. } => row.parent = format!("{session_label} / {title}"),
                    Location::Session => {}
                }
            }
            Some(LocalRows { session: current.to_owned(), revision, names, rows })
        });
        let changed = next != search.local;
        search.local = next;
        if changed {
            self.unpaint();
        }
        changed
    }

    pub fn poll(&mut self, current: &str, view: Option<SessionView<'_>>, announced: &Announced) -> bool {
        let mut changed = false;
        if let Some(reply) = &mut self.list_reply {
            match reply.try_recv() {
                Ok(Ok((sessions, observed))) => {
                    self.list_reply = None;
                    self.observed = observed;
                    self.set_sessions(sessions, current);
                    changed = true;
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
                _ => {
                    self.list_reply = None;
                    self.list_failed = true;
                    changed = true;
                }
            }
        }
        if let Some(observed) = &mut self.observed {
            let status = observed.inventory.poll();
            let reader = &observed.reader;
            let status = if !reader.ctl.is_up() || reader.ctl.connection() != reader.connection {
                InventoryStatus::Disconnected
            } else {
                observed.inventory.repair(reader);
                status
            };
            changed |= self.accept_inventory(status, current);
        }
        if !self.inventory_disconnected
            && let Some(search) = &mut self.search
        {
            changed |= search.poll(&self.sessions, current, view, announced, self.observed.as_ref());
            if let Some(observed) = &mut self.observed {
                changed |= search.repair_views(&self.sessions, announced, observed);
            }
            if changed {
                self.unpaint();
            }
        }
        changed
    }

    fn accept_inventory(&mut self, status: InventoryStatus, current: &str) -> bool {
        if self.inventory_disconnected {
            return false;
        }
        match status {
            InventoryStatus::Unchanged => false,
            InventoryStatus::Updated(sessions) => {
                self.set_sessions(sessions, current);
                true
            }
            InventoryStatus::Disconnected => {
                self.inventory_disconnected = true;
                self.observed = None;
                self.sessions.clear();
                self.session_rows.clear();
                self.selected = None;
                if let Some(search) = &mut self.search {
                    search.worker.abort_all();
                    search.view_reads.abort_all();
                    search.updates = None;
                    search.catalogs.clear();
                }
                self.unpaint();
                true
            }
        }
    }

    pub fn draw(&mut self, f: &mut Frame, area: Rect, active: SessionView<'_>, attached: &str) {
        let previous = self.painted.take();
        let w = area.w.min(96);
        self.visible = w >= 10 && area.h >= 3;
        if !self.visible {
            return;
        }
        let first = self.selected.is_none().then(|| self.rows().first().map(|row| row.target.clone())).flatten();
        self.selected = self.selected.take().or(first);
        let rows = self.rows();
        let search = self.search.as_ref();
        let compact = search.is_some() && area.h == 3;
        let overhead = if compact { 2 } else { 2 + u16::from(search.is_some()) };
        let h = overhead + rows.len().clamp(1, usize::from(area.h - overhead)) as u16;
        let r = Rect { x: area.x + (area.w - w) / 2, y: area.y + (area.h - h) / 3, w, h };
        let bg = ui::picker_box(f, r, if search.is_some() { "Find target" } else { "sessions" });
        f.cursor = None;
        let (x, width) = (r.x + 1, w - 2);
        let plain = Cell { fg: Color::White, bg, ..Cell::default() };
        let muted = Cell { fg: Color::Grey, bg, ..Cell::default() };
        if let Some(search) = search {
            let prompt = if width >= 16 { " Filter: " } else { " / " };
            let room = usize::from(width).saturating_sub(prompt.width());
            let mut start = search.query.len();
            let mut used = 0;
            for (at, glyph) in search.query.grapheme_indices(true).rev() {
                used += glyph.width();
                if used > room {
                    break;
                }
                start = at;
            }
            f.put_clipped(x, r.y + 1, width, &format!("{prompt}{}", &search.query[start..]), &plain);
        }
        if !compact {
            let hint = match search {
                _ if self.inventory_disconnected => " esc back ",
                None if self.list_reply.is_some() => " esc close ",
                None => " enter switch · / search · n new · g hosts · tab activity · esc close ",
                Some(search) if search.updates.is_some() => " Searching… · ↑↓ select · enter open · esc back ",
                Some(search) if search.partial => " Partial results · ↑↓ select · enter open · esc back ",
                Some(_) => " ↑↓ select · enter open · esc back ",
            };
            f.put_clipped(x, r.y + h - 1, width, hint, &muted);
        }
        let selected = rows.iter().position(|row| Some(&row.target) == self.selected.as_ref());
        let visible = usize::from(h - overhead);
        let start = selected.map_or(0, |i| (i + 1).saturating_sub(visible));
        let first_row = r.y + 1 + u16::from(search.is_some());
        if rows.is_empty() {
            let hint = if self.inventory_disconnected {
                " Session list disconnected; reopen picker"
            } else if self.list_reply.is_some() {
                " Reading sessions…"
            } else if self.list_failed {
                " Could not list sessions"
            } else if search.is_some_and(|s| s.updates.is_some()) {
                " Searching…"
            } else if search.is_some() {
                " No matching targets"
            } else {
                " No sessions"
            };
            f.put_clipped(x, first_row, width, hint, &muted);
        }
        let mut painted = None;
        for (i, row) in rows.iter().enumerate().skip(start).take(visible) {
            let y = first_row + (i - start) as u16;
            let highlighted = selected == Some(i);
            let cursor = if highlighted { '>' } else { ' ' };
            let style = if highlighted {
                painted = Some(row.target.clone());
                ui::fill(f, Rect { x, y, w: width, h: 1 }, Color::Cyan);
                Cell { fg: Color::Black, bg: Color::Cyan, ..Cell::default() }
            } else {
                plain.clone()
            };
            let here = match row.target.location {
                Location::Session => row.target.session == attached,
                _ => row.target.in_view(active, true),
            };
            if search.is_some() {
                let marker = if here { '*' } else { ' ' };
                let detail = if row.program.is_empty() || row.program == row.title {
                    String::new()
                } else {
                    format!(" · {}", row.program)
                };
                let parent = if row.parent.is_empty() { String::new() } else { format!(" · {}", row.parent) };
                let kind = if width < 26 { &row.target.kind()[..1] } else { row.target.kind() };
                let text = format!("{cursor}{marker} {kind} {}{detail}{parent}", row.title);
                draw_id_row(f, x, y, width, &text, row.target.id(), &style);
            } else {
                let slot = if i < 9 { (i + 1).to_string() } else { " ".into() };
                let mark = if here { "  (attached)" } else { "" };
                let line = format!("{cursor}{slot} {}{mark}", row.title);
                draw_id_row(f, x, y, width, &line, row.target.id(), &style);
            }
        }
        if painted != previous {
            self.paint += 1;
        }
        self.painted = painted;
    }
}

fn draw_id_row(f: &mut Frame, x: u16, y: u16, width: u16, text: &str, id: &str, style: &Cell) {
    let id = format!("[{}]", short(id));
    let id_width = id.width() as u16;
    let text_width = if width >= id_width + 16 { width - id_width - 1 } else { width };
    f.put_clipped(x, y, text_width, text, style);
    if text_width != width {
        f.put_clipped(x + text_width + 1, y, id_width, &id, style);
    }
}

#[derive(PartialEq, Eq)]
struct LocalRows {
    session: String,
    revision: u64,
    names: HashMap<String, String>,
    rows: Vec<Row>,
}

#[derive(Default)]
struct Search {
    query: String,
    catalogs: HashMap<String, Catalog>,
    local: Option<LocalRows>,
    updates: Option<mpsc::UnboundedReceiver<Update>>,
    worker: JoinSet<()>,
    view_reads: JoinSet<(String, Option<Catalog>, bool)>,
    started: bool,
    partial: bool,
}

enum Update {
    View(String, Catalog),
    Programs(String, u64, u64, HashMap<String, Vec<String>>),
    Partial,
}

impl Search {
    fn catalog_rows(&self, session: &str) -> &[Row] {
        let Some(catalog) = self.catalogs.get(session) else { return &[] };
        match &self.local {
            Some(local) if local.session == session && local.revision == catalog.revision => &local.rows,
            _ => &catalog.rows,
        }
    }

    fn poll(
        &mut self,
        sessions: &[SessionEntry],
        current: &str,
        view: Option<SessionView<'_>>,
        announced: &Announced,
        observed: Option<&Observed>,
    ) -> bool {
        let before = self.catalogs.len();
        self.catalogs.retain(|id, catalog| {
            !announced.newer_than(id, catalog.revision)
                && !observed.is_some_and(|o| o.inventory.announced.newer_than(id, catalog.revision))
        });
        let mut changed = self.catalogs.len() != before;
        if changed && self.started {
            self.partial = true;
        }
        if let Some(view) = view.filter(|view| {
            !announced.newer_than(current, view.revision())
                && !observed.is_some_and(|o| {
                    o.inventory.announced.newer_than(current, view.revision())
                        || o.inventory.view_repairs.contains_key(current)
                })
        }) && let Some(entry) = sessions.iter().find(|s| s.id == current)
            && !self.catalogs.get(current).is_some_and(|catalog| catalog.revision >= view.revision())
        {
            self.catalogs.insert(current.into(), Catalog::new(entry, view));
            changed = true;
        }
        if !self.started && !self.query.trim().is_empty() && !sessions.is_empty() {
            if let Some(observed) = observed {
                let (tx, rx) = mpsc::unbounded_channel();
                // Sessions discovered after opening are listed as metadata only.
                let sessions = sessions
                    .iter()
                    .filter(|s| observed.inventory.searchable.contains(&s.id))
                    .map(|s| {
                        let known = self.catalogs.get(&s.id).map(|c| (c.revision, c.watermark, c.terminals.clone()));
                        ScanSession { entry: s.clone(), known }
                    })
                    .collect();
                self.worker.spawn(scan(observed.reader.clone(), sessions, tx));
                self.updates = Some(rx);
            } else {
                self.partial = true;
            }
            self.started = true;
            changed = true;
        }
        let observer_announced = observed.map(|o| &o.inventory.announced);
        while let Some(updates) = &mut self.updates {
            match updates.try_recv() {
                Ok(Update::View(id, catalog))
                    if observed.is_some_and(|o| {
                        o.inventory.view_repairs.get(&id).is_some_and(|read| catalog.watermark < read.floor())
                    }) => {}
                Ok(update) => changed |= self.apply(update, sessions, announced, observer_announced),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.updates = None;
                    changed = true;
                }
            }
        }
        changed
    }

    fn repair_views(&mut self, sessions: &[SessionEntry], announced: &Announced, observed: &mut Observed) -> bool {
        if !self.started {
            return false;
        }
        let repairs = &mut observed.inventory.view_repairs;
        let mut changed = false;
        while let Some(reply) = self.view_reads.try_join_next() {
            let Ok((id, sample, partial)) = reply else { continue };
            let Some(read) = repairs.get_mut(&id) else { continue };
            if read.finish(sample.as_ref().map(|catalog| catalog.watermark))
                && let Some(catalog) = sample
            {
                changed |=
                    self.apply(Update::View(id, catalog), sessions, announced, Some(&observed.inventory.announced));
                self.partial |= partial;
            }
        }
        for (id, read) in repairs {
            if self.catalogs.get(id).is_some_and(|catalog| catalog.watermark < read.floor()) {
                self.catalogs.remove(id);
                changed = true;
            }
            if self.view_reads.is_empty()
                && let Some(entry) = sessions.iter().find(|entry| &entry.id == id)
                && read.begin()
            {
                let entry = entry.clone();
                let reader = observed.reader.clone();
                let floor = read.floor();
                self.view_reads.spawn(async move {
                    let mut catalog = read_catalog(&reader, &entry).await;
                    let mut partial = false;
                    if let Some(catalog) = catalog.as_mut().filter(|catalog| catalog.watermark >= floor) {
                        let (mut programs, incomplete) =
                            read_programs(&reader, &entry.id, catalog.terminals.clone(), catalog.watermark).await;
                        catalog.add_programs(&mut programs);
                        partial = incomplete;
                    }
                    (entry.id, catalog, partial)
                });
            }
        }
        changed
    }

    fn apply(
        &mut self,
        update: Update,
        sessions: &[SessionEntry],
        announced: &Announced,
        observer_announced: Option<&Announced>,
    ) -> bool {
        match update {
            Update::View(id, catalog) => {
                if !sessions.iter().any(|s| s.id == id)
                    || announced.newer_than(&id, catalog.revision)
                    || observer_announced.is_some_and(|a| a.newer_than(&id, catalog.revision))
                    || self
                        .catalogs
                        .get(&id)
                        .is_some_and(|known| (known.revision, known.watermark) >= (catalog.revision, catalog.watermark))
                {
                    return false;
                }
                self.catalogs.insert(id, catalog);
            }
            Update::Programs(id, revision, seq, mut programs) => {
                let Some(catalog) = self.catalogs.get_mut(&id).filter(|c| (c.revision, c.watermark) == (revision, seq))
                else {
                    return false;
                };
                catalog.add_programs(&mut programs);
            }
            Update::Partial => self.partial = true,
        }
        true
    }
}

struct ScanSession {
    entry: SessionEntry,
    known: Option<(u64, u64, Vec<String>)>,
}

async fn read_catalog(reader: &Reader, entry: &SessionEntry) -> Option<Catalog> {
    let (view, seq) = reader
        .ctl
        .call_seq_on_connection_within(reader.connection, "session.view", json!({"session_id": entry.id}), READ_WITHIN)
        .await
        .ok()?;
    let view = session::unwrap_view(view);
    let view = SessionView::of(&view);
    if view.session_id() != Some(&entry.id) {
        return None;
    }
    let mut catalog = Catalog::new(entry, view);
    catalog.watermark = seq;
    Some(catalog)
}

async fn read_programs(
    reader: &Reader,
    session: &str,
    blocks: Vec<String>,
    floor: u64,
) -> (HashMap<String, Vec<String>>, bool) {
    let mut reads = JoinSet::new();
    let mut blocks = blocks.into_iter();
    let mut programs = HashMap::new();
    let mut partial = false;
    loop {
        for block in blocks.by_ref().take(PROCESS_READS - reads.len()) {
            let (ctl, connection, id) = (reader.ctl.clone(), reader.connection, session.to_owned());
            reads.spawn(async move {
                let result = ctl
                    .call_seq_on_connection_within(
                        connection,
                        "com.superlogical.terminal.process",
                        json!({"session_id": id, "block_id": block, "args": {}}),
                        READ_WITHIN,
                    )
                    .await;
                (block, result)
            });
        }
        let Some(Ok((block, result))) = reads.join_next().await else { break };
        match result {
            Ok((sample, seq)) if seq >= floor => {
                if let Some(process) =
                    Process::parse(&sample["foreground"]).or_else(|| Process::parse(&sample["child"]))
                {
                    programs.insert(block, program_names(&process));
                }
            }
            _ => partial = true,
        }
    }
    (programs, partial)
}

async fn scan(reader: Arc<Reader>, sessions: Vec<ScanSession>, tx: mpsc::UnboundedSender<Update>) {
    for ScanSession { entry, known } in sessions {
        if !reader.ctl.is_up() {
            let _ = tx.send(Update::Partial);
            break;
        }
        let (revision, watermark, blocks) = match known {
            Some(known) => known,
            None => {
                let Some(catalog) = read_catalog(&reader, &entry).await else {
                    let _ = tx.send(Update::Partial);
                    continue;
                };
                let known = (catalog.revision, catalog.watermark, catalog.terminals.clone());
                if tx.send(Update::View(entry.id.clone(), catalog)).is_err() {
                    return;
                }
                known
            }
        };
        let (programs, partial) = read_programs(&reader, &entry.id, blocks, watermark).await;
        if partial {
            let _ = tx.send(Update::Partial);
        }
        if tx.send(Update::Programs(entry.id, revision, watermark, programs)).is_err() {
            return;
        }
    }
}

fn program_names(process: &Process) -> Vec<String> {
    process
        .script
        .as_deref()
        .into_iter()
        .chain(process.argv0.as_deref().map(|name| name.trim_start_matches('-')))
        .chain([process.name.as_str()])
        .map(|name| label(name.rsplit('/').next(), ""))
        .filter(|name| !name.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect { x: 0, y: 0, w: 80, h: 10 };

    fn session(id: &str, label: &str) -> SessionEntry {
        SessionEntry { id: id.into(), label: label.into() }
    }

    fn view(id: &str, revision: u64) -> Value {
        json!({
            "session_id":id, "revision":revision, "active_window_id":"window-01",
            "windows":[{
                "window_id":"window-01", "label":"Éditeur", "focused_block_id":"pane-100",
                "layers":[{"blocks":[
                    {"block_id":"pane-100","label":"作業","flavor":"com.superlogical.terminal.shell"},
                    {"block_id":"pane-200","label":"作業","flavor":"com.superlogical.terminal.shell"}
                ]}]
            }]
        })
    }

    fn draw(picker: &mut Picker) -> Frame {
        let mut frame = Frame::new(AREA.w, AREA.h);
        picker.draw(&mut frame, AREA, SessionView::of(&view("session-01", 8)), "session-01");
        frame
    }

    fn frame_text(frame: &Frame) -> String {
        (0..frame.rows)
            .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>() + "\n")
            .collect()
    }

    #[test]
    fn attached_window_names_keep_ids_raw_terms_and_other_sessions_separate() {
        let mut picker = Picker::new(1, 1);
        let attached = session("session-01", "Attached");
        let other = session("session-02", "Other");
        picker.set_sessions(vec![attached.clone(), other.clone()], &attached.id);
        picker.start_search();
        let mut local_view = view(&attached.id, 8);
        local_view["windows"].as_array_mut().unwrap().push(json!({"window_id": "window-02", "label": "Second"}));
        let search = picker.search.as_mut().unwrap();
        search.catalogs.insert(attached.id.clone(), Catalog::new(&attached, SessionView::of(&local_view)));
        search.catalogs.insert(other.id.clone(), Catalog::new(&other, SessionView::of(&view(&other.id, 8))));
        let names = HashMap::from([("window-01".into(), "Build".into()), ("window-02".into(), "Build".into())]);
        assert!(picker.decorate_current(&attached.id, Some((8, names.clone())), true));
        assert!(!picker.decorate_current(&attached.id, Some((8, names)), false));

        picker.paste("window build");
        draw(&mut picker);
        let first = picker.chosen().unwrap().target;
        assert_eq!(first.location, Location::Window("window-01".into()));
        picker.move_selection(KeyCode::Down);
        draw(&mut picker);
        let second = picker.chosen().unwrap().target;
        assert_eq!(second.location, Location::Window("window-02".into()));
        assert_eq!(first.session, attached.id);
        assert_eq!(second.session, attached.id);

        picker.stop_search(&attached.id);
        picker.start_search();
        let search = picker.search.as_mut().unwrap();
        search.catalogs.insert(attached.id.clone(), Catalog::new(&attached, SessionView::of(&local_view)));
        let names = HashMap::from([("window-01".into(), "Build".into())]);
        assert!(picker.decorate_current(&attached.id, Some((8, names)), true));
        picker.paste("pane éditeur build pane-100");
        assert!(frame_text(&draw(&mut picker)).contains("Attached / Build"));
        assert_eq!(picker.chosen().unwrap().target.id(), "pane-100");
        assert!(picker.decorate_current(&attached.id, None, false));
        assert!(picker.chosen().is_none());
        assert!(picker.rows().is_empty());
    }

    #[test]
    fn filters_unicode_parents_programs_and_full_ids() {
        let mut picker = Picker::new(1, 1);
        let current = session("session-01", "Atelier");
        picker.set_sessions(vec![current.clone()], &current.id);
        picker.start_search();
        let mut catalog = Catalog::new(&current, SessionView::of(&view(&current.id, 8)));
        let sample =
            Process { name: "python3".into(), script: Some("/fixture/Compilateur.py".into()), ..Process::default() };
        catalog.add_programs(&mut HashMap::from([("pane-200".into(), program_names(&sample))]));
        picker.search.as_mut().unwrap().catalogs.insert(current.id.clone(), catalog);

        picker.paste("ATELIER ÉDITEUR 作業 python3");
        let grid = frame_text(&draw(&mut picker));
        assert!(grid.contains("Pane 作業 · Compilateur.py · Atelier / Éditeur"));
        assert!(!grid.contains("[pane-100]"));
        assert_eq!(picker.chosen().map(|choice| choice.target.id().to_owned()).as_deref(), Some("pane-200"));

        picker.stop_search(&current.id);
        picker.start_search();
        picker.paste("SESSION-01");
        draw(&mut picker);
        assert!(matches!(picker.chosen(), Some(Choice { target: Target { location: Location::Session, .. }, .. })));

        picker.paste(" absent");
        let grid = frame_text(&draw(&mut picker));
        assert!(grid.contains("No matching targets"));
        assert!(picker.chosen().is_none());

        picker.stop_search(&current.id);
        picker.start_search();
        picker.paste("e\u{301}");
        picker.backspace();
        assert_eq!(picker.search.as_ref().unwrap().query, "");
    }

    #[test]
    fn duplicate_labels_keep_the_painted_id_and_stale_views_cannot_replace_it() {
        let a = session("session-01", "Duplicate");
        let b = session("session-02", "Duplicate");
        let mut picker = Picker::new(1, 1);
        picker.set_sessions(vec![a.clone(), b.clone()], &a.id);
        picker.start_search();
        picker.paste("édITEUR 作業");
        let mut announced = Announced::default();
        let search = picker.search.as_mut().unwrap();
        for entry in [&a, &b] {
            assert!(search.apply(
                Update::View(entry.id.clone(), Catalog::new(entry, SessionView::of(&view(&entry.id, 8)))),
                &picker.sessions,
                &announced,
                None,
            ));
        }
        draw(&mut picker);
        picker.move_selection(KeyCode::Down);
        assert!(picker.chosen().is_none(), "a highlight must be painted first");
        draw(&mut picker);
        let Choice { target, revision, .. } = picker.chosen().unwrap();
        assert_eq!((target.session.as_str(), target.id(), revision), ("session-01", "pane-200", 8));

        announced.note(&a.id, 9);
        picker.remove_session(&a.id);
        let search = picker.search.as_mut().unwrap();
        assert!(!search.apply(
            Update::View(a.id.clone(), Catalog::new(&a, SessionView::of(&view(&a.id, 8)))),
            &picker.sessions,
            &announced,
            None,
        ));
        assert!(!search.apply(
            Update::View(b.id.clone(), Catalog::new(&b, SessionView::of(&view(&b.id, 7)))),
            &picker.sessions,
            &announced,
            None,
        ));
        draw(&mut picker);
        assert!(picker.chosen().is_none(), "a matching replacement must never take the old highlight");
        picker.move_selection(KeyCode::Down);
        draw(&mut picker);
        assert_eq!(picker.chosen().unwrap().target.session, b.id);
    }

    #[test]
    fn picker_updates_peer_session_rows_on_the_observer_watermark() {
        let a = session("session-01", "Duplicate");
        let b = session("session-02", "Duplicate");
        let (tx, rx) = mpsc::unbounded_channel();
        let created = |entry: &SessionEntry| json!({"type":"session_created", "payload":{"session":{"session_id":entry.id,"label":entry.label}}});
        let send = |connection, seq, event| {
            tx.send(Event::Server { connection, seq, event, received_at: std::time::Instant::now() }).unwrap();
        };
        send(4, 9, created(&b)); // Queued before the snapshot, already superseded.
        send(3, 20, created(&b)); // Not part of this observer generation.
        let mut inventory = Inventory::new(4, rx, vec![a.clone()], 10);
        let mut picker = Picker::new(1, 1);
        picker.set_sessions(inventory.list.entries.clone(), &a.id);
        assert!(!picker.accept_inventory(inventory.poll(), &a.id));
        picker.start_search();
        picker.paste("duplicate");
        draw(&mut picker);
        assert_eq!(picker.chosen().unwrap().target.session, a.id);

        send(4, 11, created(&b));
        assert!(picker.accept_inventory(inventory.poll(), &a.id));
        assert!(picker.chosen().is_none(), "a changed inventory must be painted first");
        assert!(!inventory.searchable.contains(&b.id), "a live row must not trigger a pane or program scan");
        draw(&mut picker);
        assert_eq!(picker.chosen().unwrap().target.session, a.id);
        picker.move_selection(KeyCode::Down);
        draw(&mut picker);
        assert_eq!(picker.chosen().unwrap().target.session, b.id);

        send(4, 12, json!({"type":"session_destroyed", "payload":{"session_id":b.id}}));
        send(4, 11, created(&b));
        assert!(picker.accept_inventory(inventory.poll(), &a.id));
        assert_eq!(picker.sessions, vec![a.clone()]);
        draw(&mut picker);
        assert!(picker.chosen().is_none(), "a matching row cannot inherit a destroyed row's highlight");
        picker.move_selection(KeyCode::Home);
        draw(&mut picker);
        assert_eq!(picker.chosen().unwrap().target.session, a.id);
    }

    #[tokio::test]
    async fn open_picker_repairs_dropped_inventory_without_rolling_back_live_rows() {
        use crate::app::test_peer::Peer;
        use tokio::time;

        time::timeout(Duration::from_secs(3), async {
            let (listener, endpoint) = Peer::listen().await;
            let (connected, mut peer) =
                tokio::join!(Control::connect_session_picker_observer(&endpoint), Peer::accept(&listener, 30, false),);
            let (ctl, events) = connected.unwrap();
            let reader = Arc::new(Reader { connection: ctl.connection(), ctl });
            let current = session("session-01", "Lab Current");
            let inventory = Inventory::new(reader.connection, events, vec![current.clone()], 10);
            let mut picker = Picker::new(1, 1);
            picker.set_sessions(vec![current], "session-01");
            picker.observed = Some(Observed { inventory, reader });
            let poll = |picker: &mut Picker| picker.poll("session-01", None, &Announced::default());
            for seq in [11, 12] {
                peer.send(json!({"type":"event", "seq":seq, "payload":{"type":"event_dropped", "payload":{
                    "event_type":"session_created"
                }}}))
                .await;
            }
            let read = loop {
                poll(&mut picker);
                if let Ok(read) = time::timeout(Duration::from_millis(20), peer.next()).await {
                    break read;
                }
            };
            assert_eq!(read["method"], "session.list");
            peer.send(json!({"type":"event", "seq":13, "payload":{"type":"session_created", "payload":{
                "session":{"session_id":"session-03","label":"Lab Live"}
            }}}))
            .await;
            while !frame_text(&draw(&mut picker)).contains("Lab Live") {
                poll(&mut picker);
                time::sleep(Duration::from_millis(5)).await;
            }
            assert!(time::timeout(Duration::from_millis(30), peer.next()).await.is_err());
            peer.send(json!({"type":"response","id":read["id"],"seq":12,"payload":{"sessions":[
                {"session_id":"session-01","label":"Lab Current"},
                {"session_id":"session-02","label":"Lab Withheld"}
            ]}}))
            .await;
            let followup = loop {
                poll(&mut picker);
                assert!(frame_text(&draw(&mut picker)).contains("Lab Live"));
                if let Ok(read) = time::timeout(Duration::from_millis(20), peer.next()).await {
                    break read;
                }
            };
            assert_eq!(followup["method"], "session.list");
            peer.send(json!({"type":"response","id":followup["id"],"seq":13,"payload":{"sessions":[
                {"session_id":"session-01","label":"Lab Current"},
                {"session_id":"session-02","label":"Lab Withheld"},
                {"session_id":"session-03","label":"Lab Live"}
            ]}}))
            .await;
            loop {
                poll(&mut picker);
                let grid = frame_text(&draw(&mut picker));
                assert!(grid.contains("Lab Live"));
                if grid.contains("Lab Withheld") {
                    break;
                }
                time::sleep(Duration::from_millis(5)).await;
            }
            assert!(time::timeout(Duration::from_millis(30), peer.next()).await.is_err());
        })
        .await
        .expect("open picker did not repair its inventory");
    }

    #[tokio::test]
    async fn open_target_search_repairs_a_dropped_view_without_showing_a_stale_read() {
        use crate::app::test_peer::Peer;
        use tokio::time;
        time::timeout(Duration::from_secs(3), async {
            let (listener, endpoint) = Peer::listen().await;
            let (connected, mut peer) =
                tokio::join!(Control::connect_session_picker_observer(&endpoint), Peer::accept(&listener, 30, false),);
            let (ctl, events) = connected.unwrap();
            let reader = Arc::new(Reader { connection: ctl.connection(), ctl });
            let entry = session("session-02", "Lab Peer");
            let inventory = Inventory::new(reader.connection, events, vec![entry.clone()], 10);
            let mut picker = Picker::new(1, 1);
            picker.set_sessions(vec![entry.clone()], "session-01");
            picker.observed = Some(Observed { inventory, reader });
            picker.start_search();
            picker.paste("window");
            let search = picker.search.as_mut().unwrap();
            search.started = true;
            search.catalogs.insert(entry.id.clone(), Catalog::new(&entry, SessionView::of(&view(&entry.id, 8))));
            let poll = |picker: &mut Picker| picker.poll("session-01", None, &Announced::default());
            let dropped_view = |seq| {
                json!({"type":"event","seq":seq,"payload":{
                    "type":"event_dropped","payload":{"event_type":"session_view_changed","session_id":entry.id}
                }})
            };
            let sample = |request: &Value, seq, rev, title: &str| {
                let mut view = view(&entry.id, rev);
                view["windows"][0]["label"] = title.into();
                view["windows"][0]["layers"] = json!([]);
                json!({"type":"response","id":request["id"],"seq":seq,"payload":{"view":view}})
            };
            peer.send(dropped_view(11)).await;
            let read = loop {
                poll(&mut picker);
                if let Ok(read) = time::timeout(Duration::from_millis(20), peer.next()).await {
                    break read;
                }
            };
            assert_eq!(read["method"], "session.view");
            assert_eq!(read["payload"]["session_id"], entry.id);
            peer.send(dropped_view(12)).await;
            peer.send(sample(&read, 11, 9, "Lab Stale Window")).await;
            let read = loop {
                poll(&mut picker);
                assert!(!frame_text(&draw(&mut picker)).contains("Lab Stale Window"));
                if let Ok(read) = time::timeout(Duration::from_millis(20), peer.next()).await {
                    break read;
                }
            };
            peer.send(sample(&read, 12, 10, "Lab New Window")).await;
            loop {
                poll(&mut picker);
                if frame_text(&draw(&mut picker)).contains("Lab New Window") {
                    break;
                }
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("open search did not repair its view");
    }

    #[test]
    fn picker_disconnect_retires_painted_rows_and_ignores_late_updates() {
        let current = session("session-01", "First");
        let live = session("session-02", "Peer");
        let (tx, rx) = mpsc::unbounded_channel();
        let mut inventory = Inventory::new(4, rx, vec![current.clone()], 10);
        let mut picker = Picker::new(1, 1);
        picker.set_sessions(inventory.list.entries.clone(), &current.id);
        picker.start_search();
        picker.paste("peer");
        let send_created = |seq: u64, entry: &SessionEntry| {
            let event = json!({"type":"session_created", "payload":{
                "session":{"session_id":entry.id,"label":entry.label}
            }});
            tx.send(Event::Server { connection: 4, seq, event, received_at: std::time::Instant::now() }).unwrap();
        };
        send_created(11, &live);
        assert!(picker.accept_inventory(inventory.poll(), &current.id));
        draw(&mut picker);
        assert_eq!(picker.chosen().unwrap().target.session, live.id);
        let old_paint = picker.paint;

        send_created(12, &session("session-03", "Peer too"));
        tx.send(Event::Lost("fixture".into())).unwrap();
        tx.send(Event::Back { resumed: false, connection: 5 }).unwrap();
        let disconnected = inventory.poll();
        assert!(matches!(disconnected, InventoryStatus::Disconnected));
        assert!(picker.accept_inventory(disconnected, &current.id));
        assert!(!picker.accept_inventory(inventory.poll(), &current.id));
        assert!(!picker.accept_inventory(InventoryStatus::Updated(vec![live]), &current.id));
        assert_ne!(picker.paint, old_paint);
        let grid = frame_text(&draw(&mut picker));
        assert!(grid.contains("Session list disconnected; reopen picker"));
        assert!(!grid.contains("[ssion-02]"));
        assert_eq!(picker.search.as_ref().unwrap().query, "peer");
        assert!(!picker.visible());
        assert!(picker.chosen().is_none());
        assert!(picker.numbered(0).is_none());
    }

    #[test]
    fn picker_inventory_without_a_live_sender_is_disconnected() {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut inventory = Inventory::new(4, rx, vec![session("session-01", "First")], 10);
        drop(tx);
        assert!(matches!(inventory.poll(), InventoryStatus::Disconnected));
    }

    #[test]
    fn compact_search_scrolls_to_show_the_selected_exact_row() {
        let mut picker = Picker::new(1, 1);
        let entries = (1..=12).map(|i| session(&format!("s-{i}"), &format!("Fixture {i}"))).collect();
        picker.set_sessions(entries, "s-1");
        picker.start_search();
        picker.move_selection(KeyCode::End);
        let area = Rect { w: 24, h: 3, ..AREA };
        let mut frame = Frame::new(area.w, area.h);
        picker.draw(&mut frame, area, SessionView::of(&Value::Null), "s-1");
        assert!(frame_text(&frame).contains("Fixture 12"));
        assert_eq!(picker.chosen().unwrap().target.session, "s-12");
    }

    #[test]
    fn confirmation_requires_the_pane_in_its_original_window() {
        let target = Target {
            session: "session-01".into(),
            location: Location::Pane { window: "window-01".into(), block: "pane-200".into() },
        };
        let mut result = view("session-01", 8);
        assert!(target.in_view(SessionView::of(&result), false));
        assert!(!target.in_view(SessionView::of(&result), true));
        result["windows"][0]["focused_block_id"] = json!("pane-200");
        assert!(target.in_view(SessionView::of(&result), true));
        result["windows"][0]["window_id"] = json!("window-02");
        result["active_window_id"] = json!("window-02");
        assert!(!target.in_view(SessionView::of(&result), false));
    }
}
