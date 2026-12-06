//! A host-local activity inventory for the session picker.

use std::{collections::BTreeMap, time::Duration};

use anyhow::Result;
use crossterm::{
    event::{KeyCode, KeyEvent, KeyModifiers},
    style::Color,
};
use rex_core::{
    control::{self, Control, Event},
    program::status::{self, State, Status},
    session::{self, SessionEntry},
    view::SessionView,
};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time,
};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use crate::{
    activity,
    frame::{Cell, Frame},
    layout::Rect,
    text_edit, ui,
};

const SESSIONS: usize = 64;
const PANES: usize = 256;
const IN_FLIGHT: usize = 8;
const READ_WITHIN: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Target {
    pub session: String,
    pub block: String,
}

#[derive(Clone)]
struct Row {
    target: Target,
    session_label: String,
    window_label: String,
    app: String,
    message: String,
    status: Status,
    sampled_through: u64,
}

impl Row {
    fn with_status(&mut self, sample: &Value, seq: u64) {
        self.sampled_through = seq;
        let records = || sample["records"].as_array().into_iter().flatten();
        self.status = status::strongest(records().map(Status::parse));
        let record = records().find(|r| Status::parse(r) == self.status);
        self.app = label(
            record.and_then(|r| {
                r["effective_app"].as_str().or_else(|| r["app"].as_str()).or_else(|| r["title"].as_str())
            }),
            "",
        );
        self.message = label(record.and_then(|r| r["msg"].as_str()), "");
    }

    fn matches(&self, terms: &[&str]) -> bool {
        terms.iter().all(|term| {
            [
                &self.session_label,
                &self.window_label,
                &self.app,
                &self.message,
                &self.target.session,
                &self.target.block,
                self.status.state.heading(),
            ]
            .iter()
            .any(|text| text.to_lowercase().contains(term))
        })
    }
}

fn label(text: Option<&str>, fallback: &str) -> String {
    text.filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback)
        .chars()
        .take(80)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn short(id: &str) -> &str {
    id.get(id.len().saturating_sub(8)..).unwrap_or(id)
}

#[derive(Default)]
enum Snapshot {
    #[default]
    Loading,
    Unavailable,
    Ready {
        rows: Vec<Row>,
        partial: bool,
        observer: Control,
    },
}

pub(crate) struct Choice {
    pub target: Target,
    observer: Control,
    // Keep the read-only connection open until the chosen target is resolved.
    _lease: watch::Receiver<Snapshot>,
}

impl Choice {
    pub(crate) async fn resolve(self) -> Result<Value> {
        resolve_pane(&self.observer, self.observer.connection(), &self.target).await
    }
}

pub(crate) struct Picker {
    updates: watch::Receiver<Snapshot>,
    query: String,
    selected: Option<Target>,
    painted: Option<(u64, Target)>,
}

impl Picker {
    pub(crate) fn new(server: String, current: String) -> Self {
        Self { updates: subscribe(server, current), query: String::new(), selected: None, painted: None }
    }

    pub(crate) fn restart(&mut self, server: String, current: String) {
        self.updates = subscribe(server, current);
        self.painted = None;
    }

    fn filtered<'a>(&self, snapshot: &'a Snapshot) -> Vec<&'a Row> {
        let Snapshot::Ready { rows, .. } = snapshot else { return Vec::new() };
        let lower = self.query.to_lowercase();
        let terms: Vec<_> = lower.split_whitespace().collect();
        rows.iter().filter(|row| row.matches(&terms)).collect()
    }

    pub(crate) fn changed(&mut self) -> bool {
        if !self.updates.has_changed().unwrap_or(false) {
            return false;
        }
        self.updates.mark_unchanged();
        // Retain an ID that disappears so Enter cannot pick its replacement.
        if self.selected.is_none() {
            self.select_first();
        }
        self.painted = None;
        true
    }

    fn select_first(&mut self) {
        self.selected = self.filtered(&self.updates.borrow()).first().map(|row| row.target.clone());
        self.painted = None;
    }

    pub(crate) fn paste(&mut self, text: &str) {
        let remaining = 120_usize.saturating_sub(self.query.chars().count());
        self.query.extend(text.chars().filter(|c| !c.is_control()).take(remaining));
        self.select_first();
    }

    pub(crate) fn key(&mut self, key: KeyEvent, committed: Option<&str>) {
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) {
            return;
        }
        match key.code {
            KeyCode::Char(c) => self.paste(&text_edit::key_text(c, committed, &mut [0; 4])),
            KeyCode::Backspace => {
                text_edit::backspace(&mut self.query);
                self.select_first();
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => {
                let snapshot = self.updates.borrow();
                let rows = self.filtered(&snapshot);
                let index = rows.iter().position(|row| Some(&row.target) == self.selected.as_ref());
                let last = rows.len().saturating_sub(1);
                let next = match key.code {
                    KeyCode::Up => index.map_or(0, |i| i.saturating_sub(1)),
                    KeyCode::Down => index.map_or(0, |i| (i + 1).min(last)),
                    KeyCode::End => last,
                    _ => 0,
                };
                self.selected = rows.get(next).map(|row| row.target.clone());
                self.painted = None;
            }
            _ => {}
        }
    }

    pub(crate) fn chosen(&self) -> Option<(u64, Choice)> {
        let (connection, target) = self.painted.as_ref()?;
        let snapshot = self.updates.borrow();
        let Snapshot::Ready { rows, observer, .. } = &*snapshot else { return None };
        if rows.iter().any(|row| &row.target == target) && observer.is_up() {
            Some((
                *connection,
                Choice { target: target.clone(), observer: observer.clone(), _lease: self.updates.clone() },
            ))
        } else {
            None
        }
    }

    pub(crate) fn draw(&mut self, f: &mut Frame, area: Rect, connection: Option<u64>, attached: &str) {
        self.painted = None;
        let snapshot = self.updates.borrow();
        let rows = self.filtered(&snapshot);
        let w = area.w.min(84);
        let partial = matches!(&*snapshot, Snapshot::Ready { partial: true, .. });
        let hints: Vec<&str> = if w >= 55 && partial {
            vec![" partial results · ↑↓ select · enter open · esc close "]
        } else if w >= 38 && !partial {
            vec![" ↑↓ select · enter open · esc close "]
        } else if w >= 24 {
            match (partial, area.h) {
                (true, ..=4) => vec!["partial ↑↓ ↵ open esc"],
                (true, 5) => vec!["partial results", "↑↓ ↵ open · esc close"],
                (true, _) => vec!["partial results", "↑↓ select · enter open", "esc close"],
                (false, ..=4) => vec!["↑↓ ↵ open · esc close"],
                (false, _) => vec!["↑↓ select · enter open", "esc close"],
            }
        } else if partial {
            vec!["partial", "↑↓ move", "↵ open", "esc exit"]
        } else {
            vec!["↑↓ move", "↵ open", "esc exit"]
        };
        let h = area.h.min((rows.len().clamp(1, 12) + 2 + hints.len()) as u16);
        if w < 10 || h < 4 {
            return;
        }
        let r = Rect { x: area.x + (area.w - w) / 2, y: area.y + (area.h - h) / 3, w, h };
        let bg = ui::picker_box(f, r, "Activity");
        let x = r.x + 1;
        let width = w - 2;
        let draw = |f: &mut Frame, y, text: &str, fg, bg| {
            f.put_clipped(x, y, width, text, &Cell { fg, bg, ..Cell::default() });
        };
        draw(f, r.y + 1, &format!(" Filter: {}", self.query), Color::White, bg);
        let hint_count = hints.len().min(usize::from(h - 3));
        for (i, hint) in hints.iter().take(hint_count).enumerate() {
            draw(f, r.y + h - hint_count as u16 + i as u16, hint, Color::Grey, bg);
        }
        if rows.is_empty() {
            let text = match &*snapshot {
                Snapshot::Loading => " Reading activity…",
                Snapshot::Unavailable => " Activity unavailable. Retrying…",
                Snapshot::Ready { rows, .. } if rows.is_empty() => " No reported activity",
                Snapshot::Ready { .. } => " No matching activity",
            };
            draw(f, r.y + 2, text, Color::Grey, bg);
        }
        let selected = rows.iter().position(|row| Some(&row.target) == self.selected.as_ref());
        let visible = usize::from(h - 2) - hint_count;
        let start = selected.map_or(0, |i| (i + 1).saturating_sub(visible));
        for (i, row) in rows.iter().enumerate().skip(start).take(visible) {
            let y = r.y + 2 + (i - start) as u16;
            let active = Some(i) == selected;
            let (fg, row_bg) = if active { (Color::Black, Color::Cyan) } else { (Color::White, bg) };
            if active {
                ui::fill(f, Rect { x, y, w: width, h: 1 }, row_bg);
                self.painted = connection.map(|connection| (connection, row.target.clone()));
            }
            let cursor = if active { ">" } else { " " };
            let marker = if row.target.session == attached { "*" } else { " " };
            let progress = match (row.status.state, row.status.progress) {
                (State::Working | State::Blocked, Some(p)) => format!(" {p}%"),
                _ => String::new(),
            };
            let app = if row.app.is_empty() { "" } else { " " };
            let message = if row.message.is_empty() { "" } else { " · " };
            let location = format!(
                " {cursor} {marker}{}{progress} · {} / {}",
                row.status.state.heading(),
                row.session_label,
                row.window_label,
            );
            let id = if width < 11 {
                short(&row.target.block).to_string()
            } else {
                format!(" [{}]", short(&row.target.block))
            };
            // Identical labels can only be distinguished if the ID survives clipping.
            let location_width = location.graphemes(true).map(|glyph| glyph.width()).sum::<usize>() as u16;
            let left = location_width.min(width.saturating_sub(id.width() as u16));
            let style = Cell { fg, bg: row_bg, ..Cell::default() };
            f.put_clipped(x, y, left, &location, &style);
            let detail = format!("{id}{app}{}{message}{}", row.app, row.message);
            f.put_clipped(x + left, y, width - left, &detail, &style);
        }
    }
}

#[derive(Default)]
struct Catalog {
    listed_through: u64,
    viewed_through: BTreeMap<String, u64>,
    panes: BTreeMap<Target, Row>,
    partial: bool,
}

impl Catalog {
    fn rows(&self) -> Vec<Row> {
        let mut rows: Vec<_> = self.panes.values().filter(|row| row.status.state != State::Idle).cloned().collect();
        rows.sort_by(|a, b| {
            (b.status.state)
                .cmp(&a.status.state)
                .then_with(|| a.session_label.cmp(&b.session_label))
                .then_with(|| a.window_label.cmp(&b.window_label))
                .then_with(|| a.target.cmp(&b.target))
        });
        rows
    }

    fn add_view(&mut self, id: &str, name: &str, view: &Value) {
        for win in SessionView::of(view).windows() {
            for block in win.blocks().filter(|b| session::is_terminal(b.raw())) {
                let Some(block) = block.id() else { continue };
                if self.panes.len() >= PANES {
                    self.partial = true;
                    return;
                }
                let target = Target { session: id.into(), block: block.into() };
                self.panes.insert(
                    target.clone(),
                    Row {
                        target,
                        session_label: label(Some(name), short(id)),
                        window_label: label(win.raw()["label"].as_str(), "Window"),
                        app: String::new(),
                        message: String::new(),
                        status: Status::default(),
                        sampled_through: 0,
                    },
                );
            }
        }
    }
}

fn subscribe(server: String, current: String) -> watch::Receiver<Snapshot> {
    let (tx, updates) = watch::channel(Snapshot::Loading);
    tokio::spawn(observe(server, current, tx));
    updates
}

async fn observe(server: String, current: String, tx: watch::Sender<Snapshot>) {
    loop {
        let budget = rex_core::server::with_bare_host_probe_time(&server, READ_WITHIN);
        let connected = tokio::select! {
            _ = tx.closed() => return,
            result = time::timeout(budget, Control::connect_activity_observer(&server)) => result,
        };
        if let Ok(Ok((ctl, events))) = connected {
            tokio::select! {
                _ = tx.closed() => {},
                _ = watch_host(&ctl, events, &current, &tx) => {},
            }
            ctl.close();
        }
        if tx.send(Snapshot::Unavailable).is_err() {
            return;
        }
        tokio::select! {
            _ = tx.closed() => return,
            _ = time::sleep(Duration::from_secs(2)) => {},
        }
    }
}

#[derive(Default)]
struct Refresh {
    inventory: Option<u64>,
    status: BTreeMap<Target, u64>,
}

impl Refresh {
    fn note(&mut self, catalog: &mut Catalog, seq: u64, event: &Value) -> bool {
        use rex_core::control::dropped::{DroppedState, TerminalState};
        let newer = |watermark| seq == 0 || seq > watermark;
        let view_newer = |id| newer(catalog.viewed_through.get(id).copied().unwrap_or(catalog.listed_through));
        let list_newer = newer(catalog.listed_through);
        let mut inventory = || self.inventory = Some(seq.max(self.inventory.unwrap_or_default()));
        match DroppedState::from_event(event) {
            Some(DroppedState::Sessions | DroppedState::SessionLabel(_)) if list_newer => {
                inventory();
                return false;
            }
            Some(DroppedState::View(id)) if view_newer(id) => {
                inventory();
                return false;
            }
            Some(DroppedState::Terminal { session, block, field: TerminalState::Status }) => {
                let target = Target { session: session.into(), block: block.into() };
                if catalog.panes.get(&target).is_some_and(|row| newer(row.sampled_through)) {
                    self.status.insert(target, seq);
                }
                return false;
            }
            _ => {}
        }
        let payload = &event["payload"];
        if event["type"] == "session_created" && list_newer {
            inventory();
            return false;
        }
        let Some(id) = payload["session_id"].as_str() else { return false };
        match event["type"].as_str() {
            Some("session_destroyed") if list_newer => {
                inventory();
                catalog.panes.retain(|target, _| target.session != id);
                true
            }
            Some("session_moved") if list_newer => {
                inventory();
                false
            }
            Some("session_event") => {
                let inner = &payload["event"];
                let fields = &inner["payload"];
                match inner["type"].as_str() {
                    Some("session_label_changed") if list_newer => {
                        inventory();
                        false
                    }
                    Some("session_view_changed") if view_newer(id) => {
                        inventory();
                        false
                    }
                    Some("block_closed") if view_newer(id) => {
                        inventory();
                        fields["block_id"].as_str().is_some_and(|block| {
                            catalog.panes.remove(&Target { session: id.into(), block: block.into() }).is_some()
                        })
                    }
                    Some("block_event")
                        if matches!(
                            fields["name"].as_str(),
                            Some("program_status_changed" | "program_status_removed")
                        ) =>
                    {
                        if let Some(block) = fields["block_id"].as_str() {
                            let target = Target { session: id.into(), block: block.into() };
                            if catalog.panes.get(&target).is_some_and(|row| seq == 0 || seq > row.sampled_through) {
                                self.status.insert(target, seq);
                            }
                        }
                        false
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }
}

async fn watch_host(
    ctl: &Control,
    mut events: mpsc::UnboundedReceiver<Event>,
    current: &str,
    tx: &watch::Sender<Snapshot>,
) -> Result<()> {
    let connection = ctl.connection();
    let initial = time::timeout(READ_WITHIN, session::bootstrap_on_connection(ctl, connection)).await??;
    let mut catalog = inventory(ctl, connection, initial, current).await;
    let mut refresh = Refresh::default();
    let mut tick = time::interval(Duration::from_millis(300));
    tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut publish = true;
    loop {
        for _ in 0..events.len() {
            if let Ok(event) = events.try_recv() {
                let Event::Server { seq, event, .. } = event else { return Ok(()) };
                publish |= refresh.note(&mut catalog, seq, &event);
            }
        }
        if publish {
            tx.send(Snapshot::Ready { rows: catalog.rows(), partial: catalog.partial, observer: ctl.clone() })?;
            publish = false;
        }
        tokio::select! {
            event = events.recv() => {
                let Some(Event::Server { seq, event, .. }) = event else { return Ok(()) };
                publish |= refresh.note(&mut catalog, seq, &event);
            }
            _ = tick.tick() => {
                if let Some(floor) = refresh.inventory.take() {
                    let list = time::timeout(READ_WITHIN, session::list_sessions_on_connection(ctl, connection)).await??;
                    if list.1 >= floor.max(catalog.listed_through) {
                        catalog = inventory(ctl, connection, list, current).await;
                    } else {
                        catalog.partial = true;
                    }
                    publish = true;
                } else if !refresh.status.is_empty() {
                    sample_status(ctl, connection, &mut catalog, std::mem::take(&mut refresh.status)).await;
                    publish = true;
                }
            }
        }
    }
}

async fn inventory(
    ctl: &Control,
    connection: u64,
    (mut sessions, seq): (Vec<SessionEntry>, u64),
    current: &str,
) -> Catalog {
    let mut catalog = Catalog { listed_through: seq, partial: sessions.len() > SESSIONS, ..Catalog::default() };
    // Read the current session first so large hosts still include its activity.
    if let Some(i) = sessions.iter().position(|s| s.id == current) {
        sessions[..=i].rotate_right(1);
    }
    for SessionEntry { id, label } in sessions.into_iter().take(SESSIONS) {
        if catalog.panes.len() >= PANES || !ctl.is_up() {
            catalog.partial = true;
            break;
        }
        let args = json!({"session_id":id});
        match ctl.call_seq_on_connection_within(connection, "session.view", args, READ_WITHIN).await {
            Ok((view, seq)) => {
                let view = session::unwrap_view(view);
                if SessionView::of(&view).session_id() == Some(&id) {
                    catalog.add_view(&id, &label, &view);
                    catalog.viewed_through.insert(id, seq);
                } else {
                    catalog.partial = true;
                }
            }
            Err(e) => {
                catalog.partial = true;
                if control::is_unanswered(&e) {
                    break;
                }
            }
        }
    }
    let targets: Vec<_> = catalog.panes.keys().map(|target| (target.clone(), 0)).collect();
    sample_status(ctl, connection, &mut catalog, targets).await;
    catalog
}

async fn sample_status(
    ctl: &Control,
    connection: u64,
    catalog: &mut Catalog,
    targets: impl IntoIterator<Item = (Target, u64)>,
) {
    let mut targets = targets
        .into_iter()
        .filter(|(target, floor)| {
            catalog.panes.get(target).is_some_and(|row| *floor == 0 || *floor > row.sampled_through)
        })
        .collect::<Vec<_>>()
        .into_iter();
    let mut reads = JoinSet::new();
    loop {
        for (target, floor) in targets.by_ref().take(IN_FLIGHT - reads.len()) {
            let ctl = ctl.clone();
            reads.spawn(async move {
                let sample = activity::read_status(&ctl, connection, &target.session, &target.block, READ_WITHIN).await;
                (target, floor, sample)
            });
        }
        let Some(Ok((target, floor, sample))) = reads.join_next().await else { break };
        if let Some(row) = catalog.panes.get_mut(&target) {
            match sample {
                Some((sample, seq)) if seq >= floor.max(row.sampled_through) => row.with_status(&sample, seq),
                _ => catalog.partial = true,
            }
        }
    }
}

async fn resolve_pane(ctl: &Control, connection: u64, target: &Target) -> Result<Value> {
    let view = session::unwrap_view(
        ctl.call_seq_on_connection_within(
            connection,
            "session.view",
            json!({"session_id":target.session}),
            READ_WITHIN,
        )
        .await?
        .0,
    );
    let current = SessionView::of(&view);
    anyhow::ensure!(
        current.session_id() == Some(&target.session)
            && current.block(&target.block).is_some_and(|b| session::is_terminal(b.raw())),
        "activity pane closed"
    );
    let (sample, _) = activity::read_status(ctl, connection, &target.session, &target.block, READ_WITHIN)
        .await
        .ok_or_else(|| anyhow::anyhow!("activity unavailable"))?;
    anyhow::ensure!(
        sample["records"].as_array().into_iter().flatten().map(Status::parse).any(|status| status.state != State::Idle),
        "activity no longer reported"
    );
    Ok(view)
}

#[cfg(test)]
mod tests {
    use crate::app::test_peer::Peer;

    use super::*;

    fn catalog() -> Catalog {
        let mut catalog = Catalog::default();
        for (session, block, state) in [
            ("a", "01", "working"),
            ("b", "02", "blocked"),
            ("c", "03", "done"),
            ("d", "04", "error"),
            ("a", "05", "idle"),
        ] {
            catalog.add_view(session, "Équipe", &json!({"windows": [{
                "label":"Build", "layers":[{"blocks":[{"block_id":block, "flavor":"com.superlogical.terminal.shell"}]}]
            }]}));
            let target = Target { session: session.into(), block: block.into() };
            catalog
                .panes
                .get_mut(&target)
                .unwrap()
                .with_status(&json!({"records": [{"app":"fixture", "state":state, "progress":45}]}), 7);
        }
        catalog
    }

    #[test]
    fn priorities_and_filter_fields_are_shared_with_the_reported_state() {
        let rows = catalog().rows();
        let states: Vec<_> = rows.iter().map(|row| row.status.state).collect();
        assert_eq!(states, [State::Blocked, State::Error, State::Working, State::Done]);
        assert_eq!(rows.iter().filter(|row| row.matches(&["équipe", "build", "fixture"])).count(), 4);
        assert!(rows[0].matches(&["02", "blocked"]));
        assert!(!rows[0].matches(&["working"]));
    }

    #[tokio::test]
    async fn long_identical_labels_leave_room_for_each_pane_id() {
        let (listener, endpoint) = Peer::listen().await;
        let peer = tokio::spawn(async move { Peer::accept(&listener, 27, false).await });
        let (ctl, _events) = Control::connect_activity_observer(&endpoint).await.unwrap();
        let _peer = peer.await.unwrap();
        let mut catalog = Catalog::default();
        catalog.add_view(
            "other",
            &"作業".repeat(20),
            &json!({"windows": [{"label":"Build", "layers":[{"blocks":[
                {"block_id":"block:00000001", "flavor":"com.superlogical.terminal.shell"},
                {"block_id":"block:00000002", "flavor":"com.superlogical.terminal.shell"}
            ]}]}]}),
        );
        for row in catalog.panes.values_mut() {
            row.status = Status { state: State::Blocked, progress: Some(45) };
        }
        let (tx, updates) = watch::channel(Snapshot::Loading);
        tx.send(Snapshot::Ready { rows: catalog.rows(), partial: true, observer: ctl.clone() }).unwrap();
        let mut picker = Picker { updates, query: String::new(), selected: None, painted: None };
        assert!(picker.changed());
        let mut frame = Frame::new(80, 5);
        picker.draw(&mut frame, Rect { x: 0, y: 0, w: 80, h: 5 }, Some(1), "attached");
        let line = |y| (0..80).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>();
        assert!(line(2).contains("[00000001]"));
        assert!(line(3).contains("[00000002]"));
        for width in 10..55 {
            let mut frame = Frame::new(width, 12);
            picker.draw(&mut frame, Rect { x: 0, y: 0, w: width, h: 12 }, Some(1), "attached");
            let lines: Vec<String> =
                (0..12).map(|y| (0..width).map(|x| frame.get(x, y).unwrap().text.as_str()).collect()).collect();
            assert!(lines.iter().any(|line| line.contains("00000001")), "width {width}: {lines:?}");
            assert!(lines.iter().any(|line| line.contains("00000002")), "width {width}: {lines:?}");
            for hint in ["partial", "↑↓", "open", if width < 24 { "exit" } else { "close" }] {
                assert!(lines.iter().any(|line| line.contains(hint)), "width {width}: {hint}: {lines:?}");
            }
        }
        for width in 24..55 {
            for height in [4, 5] {
                let mut frame = Frame::new(width, height);
                picker.draw(&mut frame, Rect { x: 0, y: 0, w: width, h: height }, Some(1), "attached");
                let line = |y| (0..width).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>();
                assert!(line(2).contains("00000001"));
                assert_eq!(frame.get(1, 2).unwrap().bg, Color::Cyan);
                assert!(line(3).contains("partial"));
                let navigation = line(height - 1);
                for hint in ["↑↓", "↵ open", "esc"] {
                    assert!(navigation.contains(hint), "{width}x{height}: {hint}: {navigation:?}");
                }
            }
        }
        ctl.close();
    }

    #[tokio::test]
    async fn closing_the_painted_row_never_selects_another_with_the_same_labels() {
        let (listener, endpoint) = Peer::listen().await;
        let peer = tokio::spawn(async move { Peer::accept(&listener, 27, false).await });
        let (ctl, _events) = Control::connect_activity_observer(&endpoint).await.unwrap();
        let _peer = peer.await.unwrap();
        let mut catalog = catalog();
        let ready = |catalog: &Catalog| Snapshot::Ready { rows: catalog.rows(), partial: false, observer: ctl.clone() };
        let (tx, updates) = watch::channel(Snapshot::Loading);
        let mut picker = Picker { updates, query: "équipe build".into(), selected: None, painted: None };
        tx.send(ready(&catalog)).unwrap();
        assert!(picker.changed());

        let mut frame = Frame::new(80, 12);
        let area = Rect { x: 0, y: 0, w: 80, h: 12 };
        picker.draw(&mut frame, area, Some(1), "a");
        let (_, chosen) = picker.chosen().unwrap();
        assert_eq!((chosen.target.session.as_str(), chosen.target.block.as_str()), ("b", "02"));

        let mut refresh = Refresh::default();
        assert!(refresh.note(
            &mut catalog,
            8,
            &json!({"type":"session_event", "payload":{
                "session_id":"b", "event":{"type":"block_closed", "payload":{"block_id":"02"}}
            }})
        ));
        tx.send(ready(&catalog)).unwrap();
        assert!(picker.chosen().is_none());
        assert!(picker.changed());
        picker.draw(&mut frame, area, Some(1), "a");
        assert!(picker.chosen().is_none());

        picker.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), None);
        assert!(picker.chosen().is_none());
        picker.draw(&mut frame, area, Some(1), "a");
        assert_eq!(picker.chosen().unwrap().1.target.session, "d");
        ctl.close();
    }

    #[tokio::test]
    async fn activity_keeps_rows_when_queued_removal_precedes_the_repair_snapshot() {
        use serde_json::json;
        time::timeout(Duration::from_secs(4), async {
            let (listener, endpoint) = Peer::listen().await;
            let (connected, mut peer) =
                tokio::join!(Control::connect_activity_observer(&endpoint), Peer::accept(&listener, 30, false));
            let (ctl, events) = connected.unwrap();
            let (tx, mut updates) = watch::channel(Snapshot::Loading);
            let worker = tokio::spawn(async move { watch_host(&ctl, events, "s", &tx).await });
            let session = json!({"session_id":"s", "label":"Lab Session"});
            let view = json!({"session_id":"s", "revision":2,"windows":[{"layers":[{"blocks":[
                {"block_id":"b", "flavor":"com.superlogical.terminal.shell"}
            ]}]}]});
            let status = json!({"records":[{"app":"Lab App", "state":"working"}]});
            let respond = |id: Value, seq, payload| json!({"type":"response","id":id,"seq":seq,"payload":payload});
            let boot = peer.next().await;
            peer.send(respond(boot["id"].clone(), 1, json!({"attach_all":{"sessions":[session.clone()]}}))).await;
            let request = peer.next().await;
            peer.send(respond(request["id"].clone(), 1, view.clone())).await;
            let request = peer.next().await;
            peer.send(respond(request["id"].clone(), 1, status.clone())).await;
            updates.changed().await.unwrap();
            peer.send(json!({"type":"event","seq":2,"payload":{"type":"event_dropped","payload":{
                "event_type":"session_view_changed","session_id":"s"
            }}}))
            .await;
            let request = peer.next().await;
            assert_eq!(request["method"], "session.list");
            peer.send(
                json!({"type":"event","seq":3,"payload":{"type":"session_destroyed","payload":{"session_id":"s"}}}),
            )
            .await;
            peer.send(respond(request["id"].clone(), 4, json!({"sessions":[session]}))).await;
            let request = peer.next().await;
            peer.send(respond(request["id"].clone(), 4, view)).await;
            let request = peer.next().await;
            peer.send(respond(request["id"].clone(), 4, status)).await;
            updates.changed().await.unwrap();
            assert!(matches!(&*updates.borrow(), Snapshot::Ready {rows,..} if rows.len() == 1));
            assert!(time::timeout(Duration::from_millis(350), peer.next()).await.is_err());
            worker.abort();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn authoritative_view_rejects_a_stale_block_even_when_the_session_still_exists() {
        let (listener, endpoint) = Peer::listen().await;
        let peer = tokio::spawn(async move {
            let mut peer = Peer::accept(&listener, 27, false).await;
            let request = peer.next().await;
            assert_eq!(request["method"], "session.view");
            assert_eq!(request["payload"]["session_id"], "b");
            peer.answer(&request, json!({"session_id":"b", "windows":[]})).await;
            peer
        });
        let (ctl, _events) = Control::connect_activity_observer(&endpoint).await.unwrap();
        let target = Target { session: "b".into(), block: "02".into() };
        let result = resolve_pane(&ctl, ctl.connection(), &target).await;
        assert_eq!(result.unwrap_err().to_string(), "activity pane closed");
        let _peer = peer.await.unwrap();
        ctl.close();
    }
}
