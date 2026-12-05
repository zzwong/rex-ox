use crossterm::{
    event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    style::Color,
};
use rex_core::{
    control::{self, Control},
    session,
    view::{SessionView, Window, balance_splits},
};
use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::{
    frame::{BOLD, Cell, Frame},
    input::InputTarget,
    layout::Rect,
    text_edit, ui,
};

use super::{App, AppMsg, CommandContext, Overlay, read_view};

const BALANCE: &str = "session.resize_pane";
const MOVE: &str = "session.move_block";
const SWAP: &str = "session.swap_blocks";
const STALE: &str = "Pane layout changed. Reopen the command.";
const PENDING: &str = "Waiting for Rex to confirm the layout change.";
const UNCONFIRMED: &str = "Layout change unconfirmed. Check the layout.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Balance,
    Swap,
    Move,
}

impl Action {
    fn method(self) -> &'static str {
        match self {
            Self::Balance => BALANCE,
            Self::Swap => SWAP,
            Self::Move => MOVE,
        }
    }
}

#[derive(Clone, Copy, Default)]
enum Side {
    #[default]
    Right,
    Below,
    Left,
    Above,
}

impl Side {
    fn next(self) -> Self {
        match self {
            Self::Right => Self::Below,
            Self::Below => Self::Left,
            Self::Left => Self::Above,
            Self::Above => Self::Right,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Below => "below",
            Self::Left => "left",
            Self::Above => "above",
        }
    }

    fn wire(self) -> (&'static str, &'static str) {
        match self {
            Self::Right => ("horizontal", "after"),
            Self::Below => ("vertical", "after"),
            Self::Left => ("horizontal", "before"),
            Self::Above => ("vertical", "before"),
        }
    }
}

struct Tile {
    window: String,
    block: String,
    text: String,
    search: String,
}

pub(super) struct Picker {
    pub(super) id: u64,
    action: Action,
    connection: u64,
    view: Value,
    rows: Vec<Tile>,
    query: String,
    selected: usize,
    side: Side,
    stamp: u64,
    painted: bool,
}

fn zoomed(window: Window<'_>) -> bool {
    window.tiled_zoomed_block_id().is_some() || window.fullscreen_zoomed_block_id().is_some()
}

fn layout(window: Window<'_>) -> Option<&Value> {
    window.tiled_layer()?.get("layout").filter(|value| value.is_object())
}

fn tiled(window: Window<'_>, block: &str) -> bool {
    window
        .tiled_layer()
        .and_then(|layer| layer["blocks"].as_array())
        .is_some_and(|blocks| blocks.iter().any(|item| item["block_id"] == block))
}

fn tiles(view: SessionView<'_>, active: &str, source: &str, action: Action) -> Vec<Tile> {
    let mut rows = Vec::new();
    for (index, window) in view.windows().enumerate() {
        let Some(id) = window.id() else { continue };
        if (action == Action::Swap && id != active) || zoomed(window) || layout(window).is_none() {
            continue;
        }
        let Some(blocks) = window.tiled_layer().and_then(|layer| layer["blocks"].as_array()) else { continue };
        let window_name = window.raw()["label"].as_str().unwrap_or("Window");
        for block in blocks {
            let Some(block_id) = block["block_id"].as_str().filter(|id| *id != source) else { continue };
            let pane_name = block["label"].as_str().unwrap_or("Pane");
            let suffix = block_id.get(block_id.len().saturating_sub(8)..).unwrap_or(block_id);
            let text = format!("{} · {} · {} / {}", index + 1, suffix, pane_name, window_name);
            let search = format!("{text} {id} {block_id}").to_lowercase();
            rows.push(Tile { window: id.into(), block: block_id.into(), text, search });
        }
    }
    rows
}

impl Picker {
    fn matching(&self) -> impl Iterator<Item = &Tile> {
        let words = self.query.to_lowercase();
        self.rows.iter().filter(move |row| words.split_whitespace().all(|word| row.search.contains(word)))
    }

    pub(super) fn paste(&mut self, text: &str, serial: &mut u64) {
        let remaining = 120_usize.saturating_sub(self.query.chars().count());
        self.query.extend(text.chars().filter(|c| !c.is_control()).take(remaining));
        self.selected = 0;
        self.invalidate(serial);
    }

    pub(super) fn invalidate(&mut self, serial: &mut u64) {
        *serial = serial.wrapping_add(1);
        self.stamp = *serial;
        self.painted = false;
    }

    fn key(&mut self, key: KeyEvent, committed: Option<&str>, serial: &mut u64) {
        if !(key.modifiers - KeyModifiers::SHIFT).is_empty() {
            return;
        }
        let last = self.matching().count().saturating_sub(1);
        match key.code {
            KeyCode::Char(c) => return self.paste(&text_edit::key_text(c, committed, &mut [0; 4]), serial),
            KeyCode::Backspace => {
                if let Some((start, _)) = self.query.grapheme_indices(true).next_back() {
                    self.query.truncate(start);
                }
                self.selected = 0;
            }
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(last),
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = last,
            KeyCode::Tab if self.action == Action::Move => self.side = self.side.next(),
            _ => return,
        }
        self.invalidate(serial);
    }

    pub(super) fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.painted = false;
        let rows: Vec<_> = self.matching().collect();
        let w = area.w.min(84);
        let h = area.h.min((rows.len().clamp(1, 12) + 3) as u16);
        frame.cursor = None;
        if w < 18 || h < 4 {
            let bg = Color::Rgb { r: 0x20, g: 0x20, b: 0x28 };
            ui::fill(frame, Rect { h: 1, ..area }, bg);
            frame.put_str(area.x, area.y, "Enlarge terminal · Esc cancels", Color::White, bg, 0);
            return;
        }
        let r = Rect { x: area.x + (area.w - w) / 2, y: area.y + (area.h - h) / 3, w, h };
        let title = if self.action == Action::Move {
            format!("Move {} · Tab changes side", self.side.label())
        } else {
            "Swap panes".into()
        };
        let bg = ui::picker_box(frame, r, &title);
        let x = r.x + 1;
        let width = w - 2;
        let text = |frame: &mut Frame, y, label: &str, fg, bg| {
            frame.put_clipped(x, y, width, label, &Cell { fg, bg, ..Cell::default() });
        };
        text(frame, r.y + 1, &format!(" Filter: {}", self.query), Color::White, bg);
        text(frame, r.y + h - 1, " ↑↓ select · Enter confirm · Esc cancel", Color::Grey, bg);

        let visible = usize::from(h - 3);
        let start = (self.selected + 1).saturating_sub(visible);
        if rows.is_empty() {
            text(frame, r.y + 2, " No matching panes", Color::Grey, bg);
        }
        for (i, row) in rows.iter().enumerate().skip(start).take(visible) {
            let y = r.y + 2 + (i - start) as u16;
            if i == self.selected {
                ui::fill(frame, Rect { x, y, w: width, h: 1 }, Color::Cyan);
                frame.put_clipped(
                    x,
                    y,
                    width,
                    &format!("> {}", row.text),
                    &Cell { fg: Color::Black, bg: Color::Cyan, attrs: BOLD, ..Cell::default() },
                );
            } else {
                text(frame, y, &format!("  {}", row.text), Color::White, bg);
            }
        }
        self.painted = rows.get(self.selected).is_some();
    }

    pub(super) fn input_target(&self) -> InputTarget {
        InputTarget::PanePicker { id: self.id, stamp: self.stamp }
    }
}

struct Destination {
    window: String,
    block: String,
    side: Side,
}

struct Plan {
    action: Action,
    shown: Value,
    destination: Option<Destination>,
}

impl Plan {
    fn calls(&self, fresh: &Value, session: &str) -> Option<Vec<Value>> {
        let shown = SessionView::of(&self.shown);
        let fresh = SessionView::of(fresh);
        let origin = shown.active_window()?;
        let current = fresh.active_window()?;
        if !fresh.supersedes(session, shown.revision())
            || current.id() != origin.id()
            || zoomed(current)
            || layout(current)? != layout(origin)?
        {
            return None;
        }
        if matches!(self.action, Action::Balance) {
            return Some(
                balance_splits(layout(current)?)
                    .into_iter()
                    .filter(|split| split.current.is_none_or(|ratio| (ratio - split.ratio).abs() > 1e-9))
                    .map(|split| {
                        json!({
                            "session_id": session, "direction": split.direction, "before_block_id": split.before,
                            "after_block_id": split.after, "ratio": split.ratio,
                        })
                    })
                    .collect(),
            );
        }
        let source = origin.focused_block_id()?;
        let destination = self.destination.as_ref()?;
        let target = fresh.window(&destination.window)?;
        if current.focused_block_id() != Some(source)
            || !tiled(current, source)
            || destination.block == source
            || !tiled(target, &destination.block)
            || zoomed(target)
            || layout(target)? != layout(shown.window(&destination.window)?)?
            || (self.action == Action::Swap && target.id() != current.id())
        {
            return None;
        }
        let payload = if self.action == Action::Swap {
            json!({"session_id": session, "block_id": source, "other_block_id": destination.block})
        } else {
            let (direction, side) = destination.side.wire();
            json!({
                "session_id": session, "block_id": source, "anchor_block_id": destination.block,
                "direction": direction, "side": side, "ratio": 0.5,
            })
        };
        Some(vec![payload])
    }
}

pub(super) struct Completion {
    pub(super) id: u64,
    pub(super) connection: u64,
    pub(super) session: String,
    pub(super) view: Option<Value>,
    pub(super) status: &'static str,
}

async fn fresh_view(ctl: &Control, connection: u64, session: &str) -> Option<Value> {
    let view = session::unwrap_view(read_view(ctl, connection, session).await.ok()?);
    (view.is_object() && SessionView::of(&view).supersedes(session, 0)).then_some(view)
}

async fn run(ctl: &Control, connection: u64, session: &str, plan: Plan) -> (Option<Value>, &'static str) {
    let method = plan.action.method();
    match ctl.call_on_connection(connection, "help.all", json!({})).await {
        Ok(help) if help["methods"].as_array().is_some_and(|methods| methods.iter().any(|m| m["name"] == method)) => {}
        Ok(_) => return (None, "This layout command is unavailable on this server."),
        Err(_) => return (None, "Could not check Rex layout commands."),
    }
    let Some(mut view) = fresh_view(ctl, connection, session).await else {
        return (None, "Could not read the pane layout.");
    };
    let Some(calls) = plan.calls(&view, session) else { return (Some(view), STALE) };
    if calls.is_empty() {
        return (Some(view), "No splits need balancing.");
    }

    let mut calls = calls.into_iter().peekable();
    while let Some(payload) = calls.next() {
        let revision = SessionView::of(&view).revision();
        let answer = ctl.call_on_connection(connection, method, payload).await;
        let refreshed = fresh_view(ctl, connection, session).await;
        let confirmed = match answer {
            Ok(reply) => reply["revision"].as_u64(),
            Err(error) if control::rpc_error_code(&error).is_some() => {
                return (refreshed, "Rex refused the layout change. Check the layout.");
            }
            Err(_) => return (refreshed, UNCONFIRMED),
        };
        let Some(fresh) = refreshed else { return (None, UNCONFIRMED) };
        let seen = SessionView::of(&fresh).revision();
        if !confirmed.is_some_and(|confirmed| confirmed > revision && seen >= confirmed) {
            return (Some(fresh), UNCONFIRMED);
        }
        // Each balance target belongs to the original tree. A revision other
        // than this resize's own change may have replaced one of its splits.
        if calls.peek().is_some() && (confirmed != revision.checked_add(1) || confirmed != Some(seen)) {
            return (Some(fresh), "Layout changed while balancing. Check the layout.");
        }
        view = fresh;
    }

    let status = match plan.action {
        Action::Balance => "Splits balanced.",
        Action::Swap => "Panes swapped.",
        Action::Move => "Pane moved.",
    };
    (Some(view), status)
}

impl App {
    pub(super) fn open_rearrangement(&mut self, action: Action, context: CommandContext) {
        let Some(connection) = context
            .connection
            .filter(|&connection| self.display.displayed() == Some(connection) && self.accepts(connection))
        else {
            self.connection_changed();
            return;
        };
        if self.rearrangement.is_some() {
            self.status = Some(PENDING.into());
            return;
        }
        if context.layout_epoch != Some(self.display.epoch()) || self.attachment.shown_has_newer_announcement() {
            self.status = Some(STALE.into());
            return;
        }
        let view = self.attachment.view();
        let Some(window) = view.active_window().filter(|&w| layout(w).is_some()) else {
            self.status = Some("No tiled layout.".into());
            return;
        };
        if zoomed(window) {
            self.status = Some("Restore the layout before rearranging panes.".into());
            return;
        }
        if action == Action::Balance {
            self.start_rearrangement(
                connection,
                Plan { action, shown: self.attachment.raw_view().clone(), destination: None },
            );
            return;
        }
        let Some(source) = window.focused_block_id().filter(|b| tiled(window, b)) else {
            self.status = Some("Focus a tiled pane first.".into());
            return;
        };
        let rows = tiles(view, view.active_window_id().unwrap_or_default(), source, action);
        if rows.is_empty() {
            self.status = Some("No other tiled pane to select.".into());
            return;
        }
        self.rearrangement_serial = self.rearrangement_serial.wrapping_add(1);
        self.show_overlay(Overlay::PanePicker(Picker {
            id: self.rearrangement_serial,
            action,
            connection,
            view: self.attachment.raw_view().clone(),
            rows,
            query: String::new(),
            selected: 0,
            side: Side::default(),
            stamp: self.rearrangement_serial,
            painted: false,
        }));
    }

    pub(super) fn rearrangement_key(
        &mut self,
        mut picker: Picker,
        key: KeyEvent,
        committed: Option<&str>,
        target: InputTarget,
    ) {
        if !matches!(target, InputTarget::PanePicker { id, .. } if id == picker.id) {
            self.overlay = Some(Overlay::PanePicker(picker));
            return;
        }
        if key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL) {
            return;
        }
        if key.code == KeyCode::Enter && key.modifiers.is_empty() && key.kind == KeyEventKind::Press {
            if !self.accepts(picker.connection) {
                self.connection_changed();
                return;
            }
            let destination = if picker.painted && target == picker.input_target() {
                picker.matching().nth(picker.selected).map(|tile| Destination {
                    window: tile.window.clone(),
                    block: tile.block.clone(),
                    side: picker.side,
                })
            } else {
                None
            };
            if let Some(destination) = destination {
                self.start_rearrangement(
                    picker.connection,
                    Plan { action: picker.action, shown: picker.view, destination: Some(destination) },
                );
                return;
            }
        } else {
            picker.key(key, committed, &mut self.rearrangement_serial);
        }
        self.overlay = Some(Overlay::PanePicker(picker));
    }

    fn start_rearrangement(&mut self, connection: u64, plan: Plan) {
        self.rearrangement_serial = self.rearrangement_serial.wrapping_add(1);
        let id = self.rearrangement_serial;
        let (ctl, tx, session) =
            (self.attachment.control().clone(), self.msg_tx.clone(), self.attachment.session().to_owned());
        let task = self.tasks.spawn(async move {
            let (view, status) = run(&ctl, connection, &session, plan).await;
            let _ = tx.send(AppMsg::Rearranged(Completion { id, connection, session, view, status }));
        });
        self.rearrangement = Some((id, task));
        self.status = Some(PENDING.into());
    }

    pub(super) fn finish_rearrangement(&mut self, completion: Completion) {
        if !self.rearrangement.as_ref().is_some_and(|(id, _)| *id == completion.id) {
            return;
        }
        self.rearrangement = None;
        if self.attachment.session() == completion.session && self.accepts(completion.connection) {
            self.on_view_reply(completion.connection, completion.view);
            self.status = Some(completion.status.into());
            self.dirty = true;
        }
    }

    pub(super) fn cancel_rearrangement(&mut self) {
        if let Some((_, task)) = self.rearrangement.take() {
            task.abort();
            self.status = Some(UNCONFIRMED.into());
        }
        if matches!(self.overlay, Some(Overlay::PanePicker(_))) {
            self.overlay = None;
        }
    }
}

#[cfg(test)]
mod tests;
