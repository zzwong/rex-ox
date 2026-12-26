//! A question can only take input after the user opens it and its frame has been painted.

use std::{
    collections::{HashSet, VecDeque},
    env, fs,
    io::{self, Read},
    path::PathBuf,
    time::{Duration, Instant},
};

use crossterm::{
    cursor::SetCursorStyle,
    event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    style::Color,
};
use rex_core::{
    prompt::{self, Answer, Kind, Prompt},
    server,
    view::SessionView,
};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::{App, AppMsg, display_text::safe_character};
use crate::{
    frame::{BOLD, Cell, CursorState, Frame},
    layout::Rect,
    ui,
};

/// The most items Custom UI lets a pick ask with. The server refuses more.
const MAX_CHOICES: usize = 2000;
const MAX_ANSWER_BYTES: usize = 4096;
const MAX_LABEL_CHARS: usize = 256;
const RECENT_CALLS: usize = 256;
const REFUSED: &str = "Script questions are disabled for this host";

#[derive(Default)]
struct Permission {
    label: Option<String>,
}

impl Permission {
    fn load(address: &str) -> Self {
        let config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
        let Some(config) = config else { return Self::default() };
        let settings = match fs::File::open(config.join("rex-tui/script-questions.json")) {
            Ok(file) => {
                const LIMIT: u64 = 64 * 1024;
                let mut bytes = Vec::new();
                if file.take(LIMIT + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > LIMIT {
                    return Self::default();
                }
                let Ok(settings) = serde_json::from_slice(&bytes) else { return Self::default() };
                settings
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => serde_json::json!({}),
            Err(_) => return Self::default(),
        };
        Self::for_server(address, &server::local_socket(), &settings)
    }

    fn for_server(address: &str, local: &str, settings: &Value) -> Self {
        if !settings.is_object() {
            return Self::default();
        }
        let Some(endpoint) = server::permission_endpoint(address) else { return Self::default() };
        let label = if server::permission_endpoint(local).as_ref() == Some(&endpoint) {
            settings
                .get("local_allow_script_questions")
                .map_or(Some(true), Value::as_bool)
                .filter(|&allowed| allowed)
                .map(|_| "This Computer".into())
        } else {
            settings["allowed_hosts"].as_array().and_then(|hosts| {
                hosts
                    .iter()
                    .filter_map(|host| server::permission_endpoint(host.as_str()?))
                    .any(|allowed| allowed == endpoint)
                    .then(|| label(&endpoint))
            })
        };
        Self { label }
    }
}

#[derive(Default)]
pub(super) struct ScriptQuestions {
    permission: Permission,
    current: Option<Question>,
    seen: VecDeque<String>,
    stamp: u64,
    dismissal: Option<(u64, &'static str)>,
}

struct PaintedQuestion {
    size: (u16, u16),
    rows: std::ops::Range<usize>,
    field: bool,
}

struct Question {
    prompt: Prompt,
    connection: u64,
    deadline: Instant,
    open: Option<u64>,
    painted: Option<PaintedQuestion>,
    text: String,
    selected: usize,
    /// The warning for items naming an icon Rex doesn't know, read once when
    /// the question opens so a redraw can't repeat it.
    icon_notice: Option<String>,
}

impl Question {
    fn decode(payload: &Value, connection: u64, deadline: Instant) -> Option<Self> {
        let raw = &payload["prompt"];
        if raw["items"].as_array().is_some_and(|items| items.len() > MAX_CHOICES) {
            return None;
        }
        let mut prompt = Prompt::parse(payload).ok()?;
        if prompt.kind == Kind::Pick {
            // An empty list is a question like any other; the overlay says so,
            // and the server leaves `items` out of the payload for one.
            let items = match raw.get("items") {
                None | Some(Value::Null) => 0,
                Some(Value::Array(items)) => items.len(),
                Some(_) => return None,
            };
            let mut ids = HashSet::new();
            if items != prompt.choices.len()
                || prompt
                    .choices
                    .iter()
                    .any(|c| c.id.is_empty() || c.id.len() > MAX_ANSWER_BYTES || !ids.insert(c.id.as_str()))
            {
                return None;
            }
        }
        prompt.title = label(&prompt.title);
        prompt.confirm = prompt.confirm.map(|s| label(&s));
        prompt.placeholder = prompt.placeholder.map(|s| label(&s));
        for choice in &mut prompt.choices {
            choice.title = label(&choice.title);
            choice.subtitle = choice.subtitle.take().map(|s| label(&s));
            choice.detail = choice.detail.take().map(|s| label(&s));
        }
        let unknown_icons: Vec<(String, String)> = prompt
            .choices
            .iter()
            .filter_map(|choice| {
                let name = choice.icon.as_deref().filter(|name| icon(Some(name)).is_none())?;
                Some((label(&choice.id), label(name)))
            })
            .collect();
        let icon_notice = icon_notice(&unknown_icons);
        let mut question = Self {
            icon_notice,
            text: String::new(),
            selected: prompt.choices.iter().position(|c| c.selected).unwrap_or(0),
            prompt,
            connection,
            deadline,
            open: None,
            painted: None,
        };
        if let Some(value) = question.prompt.value.take().filter(|_| question.prompt.kind == Kind::Input) {
            question.append_text(&value);
        }
        Some(question)
    }

    fn editing(&self) -> bool {
        self.prompt.kind == Kind::Input || (self.prompt.allow_other && self.selected == self.prompt.choices.len())
    }

    fn can_answer(&self, size: (u16, u16), navigating: bool) -> bool {
        let Some(paint) = &self.painted else { return false };
        if paint.size != size {
            return false;
        }
        // A burst of arrow keys can scroll past the last painted item before the next frame.
        if navigating {
            true
        } else if self.editing() {
            paint.field
        } else {
            self.prompt.choices.is_empty() || paint.rows.contains(&self.selected)
        }
    }

    fn append_text(&mut self, text: &str) {
        for ch in text.chars().filter(|&ch| safe_character(ch)) {
            if self.text.len() + ch.len_utf8() > MAX_ANSWER_BYTES {
                break;
            }
            self.text.push(ch);
        }
    }

    fn key(&mut self, key: KeyEvent, text: Option<&str>, can_submit: bool) -> Option<Answer> {
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        match key.code {
            KeyCode::Esc => return Some(Answer::Cancelled),
            KeyCode::Char('c') if ctrl => return Some(Answer::Cancelled),
            _ if !can_submit => return None,
            KeyCode::Enter if key.kind == KeyEventKind::Press && plain => {
                if self.editing() {
                    return Some(Answer::Text(std::mem::take(&mut self.text)));
                }
                let ids = if self.prompt.multiple {
                    self.prompt.choices.iter().filter(|c| c.selected).map(|c| c.id.clone()).collect()
                } else {
                    // An empty list has no row to answer with, and Enter asks rather than invents one.
                    vec![self.prompt.choices.get(self.selected)?.id.clone()]
                };
                return Some(Answer::Ids(ids));
            }
            KeyCode::Up if plain && self.prompt.kind == Kind::Pick => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down if plain && self.prompt.kind == Kind::Pick => {
                let last = (self.prompt.choices.len() + usize::from(self.prompt.allow_other)).saturating_sub(1);
                self.selected = (self.selected + 1).min(last);
            }
            KeyCode::Char(' ') if plain && self.prompt.multiple && key.kind == KeyEventKind::Press => {
                if let Some(choice) = self.prompt.choices.get_mut(self.selected) {
                    choice.selected = !choice.selected;
                }
            }
            KeyCode::Backspace if plain && self.editing() => {
                if let Some((start, _)) = self.text.grapheme_indices(true).next_back() {
                    self.text.truncate(start);
                }
            }
            KeyCode::Char('u') if ctrl && self.editing() => self.text.clear(),
            KeyCode::Char(ch) if self.editing() => {
                if let Some(text) = text {
                    self.append_text(text);
                } else if (key.modifiers - KeyModifiers::SHIFT).is_empty() {
                    self.append_text(ch.encode_utf8(&mut [0; 4]));
                }
            }
            _ => {}
        }
        None
    }

    fn draw(&self, f: &mut Frame, host: &str, view: Option<SessionView<'_>>) -> Option<PaintedQuestion> {
        f.cursor = None;
        if !fits((f.cols, f.rows)) {
            return too_small(f);
        }

        let w = f.cols.min(72);
        let width = w - 4;
        let mut host = wrapped(&format!("From {host}"), width, 2);
        if let Some(pane) = &self.prompt.pane {
            let source = pane.source(view);
            if source.location.width() > usize::from(width) {
                return too_small(f);
            }
            host.push(if source.location.width() == usize::from(width) {
                source.location
            } else {
                wrapped(&label(&source.label()), width, 1).remove(0)
            });
        }
        let fallback = if self.prompt.kind == Kind::Input { "Enter an answer" } else { "Choose an answer" };
        let title = if self.prompt.title.is_empty() { fallback } else { &self.prompt.title };
        let title = wrapped(title, width, 3);
        let choices = self.prompt.choices.len() + usize::from(self.prompt.allow_other);
        let notice = self.icon_notice.as_deref().map(|text| wrapped(text, width, 2)).unwrap_or_default();
        let reserved = host.len() + title.len() + notice.len() + 4;
        let Some(room) = usize::from(f.rows).checked_sub(reserved) else { return too_small(f) };
        let visible = choices.min(room.saturating_sub(1)).min(10);
        if choices > 0 && visible == 0 {
            return too_small(f);
        }
        let h = (reserved + visible) as u16;
        let r = Rect { x: (f.cols - w) / 2, y: (f.rows - h) / 2, w, h };
        let bg = Color::Rgb { r: 0x20, g: 0x20, b: 0x28 };
        let border = Cell { fg: Color::Cyan, bg, ..Cell::default() };
        let normal = Cell { fg: Color::White, bg, ..Cell::default() };
        let subdued = Cell { fg: Color::Grey, bg, ..Cell::default() };
        let warning = Cell { fg: Color::Yellow, bg, ..Cell::default() };
        let selected = Cell { fg: Color::Black, bg: Color::Cyan, attrs: BOLD, ..Cell::default() };
        ui::fill(f, r, bg);
        let box_title = if self.icon_notice.is_some() { "Question · Icons omitted" } else { "Script question" };
        ui::draw_box(f, r, box_title, &border);
        let x = r.x + 2;
        let mut y = r.y + 1;
        for (lines, style) in [(&host, &subdued), (&title, &normal), (&notice, &warning)] {
            for line in lines {
                f.put_clipped(x, y, width, line, style);
                y += 1;
            }
        }
        let first = self.selected.saturating_sub(visible / 2).min(choices - visible);
        let rows = first..first + visible;
        for i in rows.clone() {
            let line = match self.prompt.choices.get(i) {
                Some(c) => {
                    let mark = if self.prompt.multiple {
                        if c.selected { "[x] " } else { "[ ] " }
                    } else if i == self.selected {
                        "› "
                    } else {
                        "  "
                    };
                    let mut line = icon_column(c.icon.as_deref());
                    line.push_str(mark);
                    line.push_str(&c.title);
                    for detail in [&c.subtitle, &c.detail].into_iter().flatten() {
                        line.push_str(" · ");
                        line.push_str(detail);
                    }
                    line
                }
                None => format!("{EMPTY_ICON}› Other answer"),
            };
            if i == self.selected {
                ui::fill(f, Rect { x, y, w: width, h: 1 }, selected.bg);
            }
            f.put_clipped(x, y, width, &line, if i == self.selected { &selected } else { &normal });
            y += 1;
        }
        if self.editing() {
            self.draw_field(f, x, y, width, &normal, &subdued);
        } else if choices == 0 {
            f.put_clipped(x, y, width, "No items", &subdued);
        } else {
            let position = format!("↑↓ Choose  {}/{}", self.selected + 1, choices);
            let keys = if self.prompt.multiple { "  Space Toggle" } else { "" };
            f.put_clipped(x, y, width, &format!("{position}{keys}"), &subdued);
        }
        // Nothing to answer with: Enter stays out of the footer, since it isn't accepted.
        let mut footer = String::from("Esc Cancel");
        if self.editing() || self.prompt.multiple || choices > 0 {
            footer.push_str(" · Enter ");
            footer.push_str(&self.confirm_label(width.saturating_sub(19).max(1)));
        }
        f.put_clipped(x, y + 1, width, &footer, &border);
        Some(PaintedQuestion { size: (f.cols, f.rows), rows, field: self.editing() })
    }

    /// The label of the control that submits, cut to `width`, with how many rows are ticked kept whole.
    fn confirm_label(&self, width: u16) -> String {
        let label = self.prompt.confirm.as_deref().unwrap_or("Submit");
        let ticked = self.prompt.choices.iter().filter(|c| c.selected).count();
        let count = (self.prompt.multiple && ticked > 0).then(|| ticked.to_string());
        let separator = u16::from(count.is_some());
        let room = width.saturating_sub(count.as_ref().map_or(0, |count| count.width() as u16) + separator);
        let mut confirm = if room == 0 { String::new() } else { wrapped(label, room, 1).remove(0) };
        if let Some(count) = count {
            if !confirm.is_empty() {
                confirm.push(' ');
            }
            confirm.push_str(&count);
        }
        confirm
    }

    fn draw_field(&self, f: &mut Frame, x: u16, y: u16, width: u16, normal: &Cell, subdued: &Cell) {
        f.put_clipped(x, y, width, "> ", normal);
        let width = width - 2;
        if self.text.is_empty() {
            let hint = self.prompt.placeholder.as_deref().unwrap_or("Answer is hidden");
            f.put_clipped(x + 2, y, width, hint, subdued);
        }
        // The qualified wire payload has no password flag. Any text answer may be sensitive.
        let count = self.text.graphemes(true).count();
        let visible = count.min(usize::from(width - 1));
        let mask = if count > visible { format!("…{}", "•".repeat(visible - 1)) } else { "•".repeat(visible) };
        f.put_clipped(x + 2, y, width, &mask, normal);
        f.cursor = Some(CursorState { x: x + 2 + visible as u16, y, style: SetCursorStyle::SteadyBar });
    }
}

fn too_small(f: &mut Frame) -> Option<PaintedQuestion> {
    if f.rows > 0 {
        let bg = Color::DarkGrey;
        let style = Cell { fg: Color::White, bg, ..Cell::default() };
        ui::fill(f, Rect { x: 0, y: 0, w: f.cols, h: 1 }, bg);
        f.put_clipped(0, 0, f.cols, "Enlarge window · Esc cancel", &style);
    }
    None
}

fn fits((w, h): (u16, u16)) -> bool {
    w >= 28 && h >= 11
}

/// What a row shows where it has no icon, so titles stay in one column.
const EMPTY_ICON: &str = "  ";

/// A Custom UI icon name as the one cell this client draws it in. Every
/// glyph is one cell wide in both Latin and CJK terminal widths, so an icon
/// never widens a row; names whose glyph would be ambiguous-width fall back
/// to ASCII. The title beside it is plain text where a host's font has no
/// glyph for the symbol. Names Rex doesn't know draw nothing.
fn icon(name: Option<&str>) -> Option<char> {
    Some(match name? {
        "document" => '=',
        "folder" => '▸',
        "branch" => 'Y',
        "terminal" => '$',
        "code" => '{',
        "server" => '◫',
        "database" => 'o',
        "package" => '#',
        "globe" => 'O',
        "link" => '&',
        "person" => '@',
        "tag" => '*',
        "clock" => '◔',
        "star" => '⋆',
        "gear" => '%',
        "plus" => '+',
        _ => return None,
    })
}

fn icon_column(name: Option<&str>) -> String {
    icon(name).map_or_else(|| EMPTY_ICON.to_owned(), |glyph| format!("{glyph} "))
}

/// How many characters of a script-supplied item id the warning shows. Long
/// enough to recognize the row, short enough to leave room for the name.
const NOTICE_ID_CHARS: usize = 80;

/// An item id as the warning shows it, ellipsized past [`NOTICE_ID_CHARS`].
fn notice_id(id: &str) -> String {
    if id.chars().count() <= NOTICE_ID_CHARS {
        return id.to_owned();
    }
    let mut short: String = id.chars().take(NOTICE_ID_CHARS - 1).collect();
    short.push('…');
    short
}

/// The warning for the items naming an icon Rex doesn't know: the first by id
/// and name, and how many items joined it, as `customize/custom-ui.md` has
/// them ignored.
fn icon_notice(unknown: &[(String, String)]) -> Option<String> {
    let (id, name) = unknown.first()?;
    let more = match unknown.len() {
        1 => String::new(),
        2 => ", and one more item does".to_owned(),
        n => format!(", and {} more items do", n - 1),
    };
    Some(format!("Item \u{201c}{}\u{201d} names an unknown icon \u{201c}{}\u{201d}{more}", notice_id(id), name))
}

fn label(text: &str) -> String {
    let bounded = ui::truncate(text, MAX_LABEL_CHARS);
    bounded.chars().map(|ch| if safe_character(ch) { ch } else { ' ' }).collect()
}

pub(super) fn wrapped(text: &str, width: u16, limit: usize) -> Vec<String> {
    let width = usize::from(width);
    let mut lines = vec![String::new()];
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let cells = grapheme.width();
        if used + cells > width {
            if lines.len() == limit {
                let line = lines.last_mut().unwrap();
                if used == width
                    && let Some((index, _)) = line.grapheme_indices(true).next_back()
                {
                    line.truncate(index);
                }
                line.push('…');
                break;
            }
            lines.push(String::new());
            used = 0;
        }
        lines.last_mut().unwrap().push_str(grapheme);
        used += cells;
    }
    lines
}

impl ScriptQuestions {
    pub(super) fn load(address: &str) -> Self {
        Self { permission: Permission::load(address), ..Self::default() }
    }

    pub(super) fn waiting(&self) -> bool {
        self.current.as_ref().is_some_and(|question| question.open.is_none())
    }

    pub(super) fn open_stamp(&self) -> Option<u64> {
        self.current.as_ref().and_then(|question| question.open).or(self.dismissal.map(|(stamp, _)| stamp))
    }

    pub(super) fn draw(&mut self, f: &mut Frame, view: Option<SessionView<'_>>) {
        if let Some((_, reason)) = self.dismissal {
            f.cursor = None;
            let bg = Color::Rgb { r: 0x20, g: 0x20, b: 0x28 };
            let style = Cell { fg: Color::Cyan, bg, ..Cell::default() };
            let Some(y) = f.rows.checked_sub(1) else { return };
            ui::fill(f, Rect { x: 0, y, w: f.cols, h: 1 }, bg);
            f.put_clipped(0, y, f.cols, &format!("Esc close · {reason}"), &style);
        } else if let Some(question) = self.current.as_mut().filter(|q| q.open.is_some())
            && let Some(host) = &self.permission.label
        {
            question.painted = question.draw(f, host, view);
        }
    }
}

impl App {
    pub(super) fn request_script_question(&mut self, connection: u64, payload: &Value, received_at: Instant) {
        if !self.accepts(connection) {
            return;
        }
        let Some(id) = payload["call_id"].as_str().filter(|id| !id.is_empty() && id.len() <= MAX_ANSWER_BYTES) else {
            return;
        };
        self.expire_script_question();
        let questions = &mut self.script_questions;
        if questions.current.as_ref().is_some_and(|q| q.prompt.call_id == id)
            || questions.seen.iter().any(|seen| seen == id)
        {
            return;
        }
        if questions.seen.len() == RECENT_CALLS {
            questions.seen.pop_front();
        }
        questions.seen.push_back(id.into());
        let deadline = payload["timeout_ms"].as_u64().and_then(|ms| received_at.checked_add(Duration::from_millis(ms)));
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return;
        }

        let reply = if questions.permission.label.is_none() {
            self.status = Some(REFUSED.into());
            self.dirty = true;
            prompt::decline(id, REFUSED)
        } else if let Some(mut question) = deadline.and_then(|deadline| Question::decode(payload, connection, deadline))
        {
            let revision = self.attachment.control().connection_info().map_or(0, |info| info.revision);
            if questions.current.is_none() && questions.dismissal.is_none() {
                question.prompt.pane = prompt::AskingPane::from_event(payload, revision);
                questions.current = Some(question);
                self.dirty = true;
                return;
            }
            prompt::decline_busy(id, revision, "another script question is pending")
        } else {
            prompt::decline(id, "unsupported or invalid script question")
        };
        self.reply_to_script_question(connection, reply, false);
    }

    pub(super) fn end_script_question(&mut self, connection: u64, payload: &Value) {
        if self
            .script_questions
            .current
            .as_ref()
            .is_some_and(|q| q.connection == connection && Some(q.prompt.call_id.as_str()) == prompt::ended(payload))
        {
            self.take_script_question(Some("Script question ended"));
        }
    }

    pub(super) fn expire_script_question(&mut self) {
        if let Some(question) = &self.script_questions.current {
            if !self.accepts(question.connection) {
                self.take_script_question(Some("Connection changed"));
            } else if Instant::now() >= question.deadline {
                self.take_script_question(Some("Script question expired"));
            }
        }
    }

    fn take_script_question(&mut self, dismiss: Option<&'static str>) -> Option<Question> {
        let question = self.script_questions.current.take()?;
        // After an external close, someone still typing must explicitly return to the pane.
        self.script_questions.dismissal = question.open.zip(dismiss);
        self.dirty = true;
        Some(question)
    }

    pub(super) fn reset_script_questions(&mut self) {
        self.take_script_question(Some("Connection changed"));
        self.script_questions.seen.clear();
    }

    pub(super) fn open_script_question(&mut self, connection: Option<u64>) {
        self.expire_script_question();
        let Some(question) = &mut self.script_questions.current else {
            self.status = Some("No script question is waiting".into());
            return;
        };
        if self.drag.is_some() {
            self.status = Some("Finish the mouse action to answer".into());
        } else if connection == Some(question.connection) {
            self.script_questions.stamp += 1;
            question.open = Some(self.script_questions.stamp);
        } else {
            self.connection_changed();
        }
    }

    pub(super) fn script_question_key(&mut self, key: KeyEvent, text: Option<&str>) {
        if self.script_questions.dismissal.is_some() {
            if key.code == KeyCode::Esc && key.kind == KeyEventKind::Press {
                self.script_questions.dismissal = None;
                self.dirty = true;
            }
            return;
        }
        let Some(question) = self.script_questions.current.as_mut() else { return };
        let navigating = matches!(key.code, KeyCode::Up | KeyCode::Down);
        if let Some(answer) = question.key(key, text, question.can_answer(self.size, navigating)) {
            self.finish_script_question(answer, None);
        }
        self.dirty = true;
    }

    pub(super) fn script_question_paste(&mut self, text: &str) {
        if let Some(question) = self.script_questions.current.as_mut()
            && question.editing()
            && question.can_answer(self.size, false)
        {
            question.append_text(text);
            self.dirty = true;
        }
    }

    pub(super) fn finish_script_question(&mut self, answer: Answer, dismiss: Option<&'static str>) {
        self.expire_script_question();
        if let Some(question) = self.take_script_question(dismiss) {
            self.reply_to_script_question(question.connection, prompt::reply(&question.prompt.call_id, &answer), true);
        }
    }

    pub(super) async fn cancel_script_question_before_close(&mut self) {
        self.expire_script_question();
        if let Some(question) = self.take_script_question(None) {
            // Closing the control connection can interrupt a queued cancellation.
            let payload = prompt::reply(&question.prompt.call_id, &Answer::Cancelled);
            let _ = self
                .attachment
                .control()
                .call_seq_on_connection_within(question.connection, "client.reply", payload, Duration::from_millis(250))
                .await;
        }
    }

    fn reply_to_script_question(&self, connection: u64, payload: Value, report: bool) {
        // The action can be waiting on this very reply. Never send it through the pane input lane.
        let reply = self.attachment.control().request_on_connection(connection, "client.reply", payload);
        let tx = self.msg_tx.clone();
        tokio::spawn(async move {
            if reply.await.is_err() && report {
                // An error from the server may quote the submitted text.
                let _ = tx.send(AppMsg::ScriptQuestionReplyFailed(connection));
            }
        });
    }
}

#[cfg(test)]
mod tests;
