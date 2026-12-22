//! Dragging a path from Rex's file browser into a shell in the same tab. Rex names the path.

use std::{
    future::Future,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use rex_core::{control, input::OwnedWrite, session, upload};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use unicode_segmentation::UnicodeSegmentation as _;

use super::{
    Drag, Msg, SurfaceKey, Workspace,
    insert_file::FileTarget,
    notifications::Toast,
    pane_gestures::ReleaseSuppression,
    tiled_drag::{DROP_BLUE, ghost, ghost_position, past_threshold},
};
use crate::{
    dirs, header,
    icons::{COMPACT, IconName, compact},
    links,
    motion::{self, Spring},
    stage::{RADIUS, float_drawn_bounds},
    theme::{Theme, alpha, color},
    toolbar::text_width,
};

pub(super) const METHOD: &str = "com.superlogical.fs.drag";
const BROWSER: &str = "com.superlogical.fs.browser";
pub(super) const MIN_REVISION: u64 = 55;
/// Quick replies would otherwise flash the chip.
const FILE_CHECK_DELAY: Duration = Duration::from_millis(150);
/// How long after the release a path may still arrive.
const FILE_DROP_GRACE: Duration = Duration::from_millis(500);
const LIGHT_DROP_ALPHA: f32 = 0.75;
const ICON_GAP: f32 = 6.0;

const TIMED_OUT: &str = "Drop timed out. Nothing inserted.";
const NOT_INSERTED: &str = "Couldn’t insert the paths.";
const IN_PROGRESS: &str = "Paste in progress. Input ignored.";
const UNCONFIRMED: &str = "Paste unconfirmed. Check the terminal.";

/// Dragged paths Rex hasn't confirmed typing. Another drop waits for the answer.
pub(super) struct FilePaste {
    id: Arc<()>,
    session: String,
    block: String,
    noticed: bool,
}

/// A pane that can give or take files, as it was when chosen.
struct FilePane {
    target: FileTarget,
    browser: bool,
    bounds: Bounds<Pixels>,
    grid: (u64, u64),
}

impl FilePane {
    fn is_current(&self, ws: &Workspace) -> bool {
        let block = &self.target.pane.block;
        ws.file_pane_ready(block, self.browser)
            && self.target.is_current_drop(ws)
            && ws.painted_bounds(block) == Some(self.bounds)
            && ws.terminals.get(block).is_some_and(|term| term.grid_identity() == self.grid)
    }
}

/// A browser row pressed while it still showed what was painted.
pub(crate) struct FilePress {
    source: FilePane,
    cell: (u16, u16),
    at: Point<Pixels>,
    rows: BrowserRows,
}

pub struct FileDrag {
    source: FilePane,
    press: Point<Pixels>,
    pointer: Point<Pixels>,
    line: u16,
    rows: BrowserRows,
    answer: Answer,
    phase: Phase,
    outline: Option<(String, Spring)>,
    timer: Option<Task<()>>,
    _asked: Task<()>,
}

enum Phase {
    Pressed,
    Held { checking: bool, other_button_released: bool },
    Released { at: Instant, target: Box<FilePane> },
}

enum Answer {
    Waiting,
    Files(Vec<Dragged>),
    Refused(&'static str),
}

#[derive(Debug, PartialEq)]
struct Dragged {
    kind: String,
    name: String,
    path: String,
}

/// The pressed row and the first line, without what selecting the row redraws.
#[derive(Debug, PartialEq)]
struct BrowserRows {
    /// Padded to the pane's width, so spaces that end a name still count.
    pressed: String,
    folder: String,
    total: String,
}

impl BrowserRows {
    fn new(pressed: &str, first: &str) -> Option<Self> {
        let mut cells = pressed.chars();
        // The selection marker is in the first cell.
        cells.next();
        let pressed = cells.as_str().strip_prefix(' ')?.trim_end_matches(['┃', '│']);
        let first = first.trim_end();
        let (folder, total) = first
            .rsplit_once('/')
            .filter(|(_, total)| total.starts_with(|c: char| c.is_ascii_digit()))
            // The counter's first number is the selected row's.
            .map(|(head, total)| (head.trim_end_matches(|c: char| c.is_ascii_digit()), total))
            .filter(|(head, _)| head.ends_with(' '))
            .unwrap_or((first, ""));
        (!pressed.trim().is_empty()).then(|| Self {
            pressed: pressed.to_owned(),
            folder: folder.trim_end().to_owned(),
            total: total.to_owned(),
        })
    }

    /// Whether the first line, as far as it shows, is the folder holding `path`.
    fn holds(&self, path: &str) -> bool {
        let Some(parent) = Path::new(path).parent().and_then(Path::to_str).map(as_drawn) else { return false };
        let parent = parent.trim_end();
        let shown = self.folder.as_str();
        let whole = match shown.strip_prefix('~') {
            // Only the server knows its home folder.
            Some(rest) => (rest.is_empty() || rest.starts_with('/')) && parent.ends_with(rest),
            None => parent == shown,
        };
        whole
            || shown.split_once('…').is_some_and(|(head, tail)| {
                parent.ends_with(tail)
                    && head.strip_prefix('~').map_or_else(|| parent.starts_with(head), |head| parent.contains(head))
            })
    }

    fn draws(&self, name: &str, folder: bool) -> bool {
        let drawn = as_drawn(name) + if folder { "/" } else { "" };
        let mut cells = self.pressed.chars();
        // An icon precedes the name.
        cells.next();
        let Some(cells) = cells.as_str().strip_prefix(' ') else { return false };
        let blank = |rest: &str| rest.trim_matches(' ').is_empty();
        cells.strip_prefix(&drawn).is_some_and(|rest| blank(rest) || is_columns(rest))
            || cells.match_indices('…').any(|(at, cut)| {
                let rest = &cells[at + cut.len()..];
                let rest = rest.strip_prefix('/').filter(|_| folder).unwrap_or(rest);
                let gap = rest.len() - rest.trim_start_matches(' ').len();
                // A cut name fills its column, short of a wide character that didn't fit.
                at > 0
                    && at < drawn.len()
                    && drawn.starts_with(&cells[..at])
                    && (gap <= 1 && blank(rest) || gap <= 6 && is_columns(rest))
            })
    }
}

fn as_drawn(name: &str) -> String {
    name.chars().map(|c| if c.is_control() { char::REPLACEMENT_CHARACTER } else { c }).collect()
}

/// Whether `rest` is the size, date and mode that end a row. Narrow panes leave out the last ones.
fn is_columns(rest: &str) -> bool {
    let fields = rest.trim_end_matches(' ');
    let padding = rest.len() - fields.len();
    let mode = fields
        .rsplit_once("  ")
        .filter(|(_, mode)| mode.len() >= 9 && mode.chars().all(|c| "-rwxsStTdlbcp@+.".contains(c)));
    let fields = mode.map_or(fields, |(head, _)| head);
    let date = fields.len().checked_sub(14).and_then(|at| fields.split_at_checked(at)).filter(|(_, date)| {
        let numbers = date.trim_start().trim_start_matches(|c: char| c.is_ascii_alphabetic());
        date.starts_with("  ")
            && date.trim_start().len() >= 10
            && matches!(date.trim_start().len() - numbers.len(), 0 | 3)
            && numbers.contains(|c: char| c.is_ascii_digit())
            && numbers.chars().all(|c| c.is_ascii_digit() || " :-/.".contains(c))
    });
    let size = date.map_or(fields, |(head, _)| head);
    let number = size.trim_start().trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = size.trim_start().len() - number.len();
    let number = number.strip_suffix(' ').unwrap_or(number);
    // Without a mode the columns reach the edge, where a scroll bar can take two cells.
    (mode.is_some() || padding <= 2)
        && size.starts_with("  ")
        && (number == "-" && unit == 0
            || unit <= 3
                && number.starts_with(|c: char| c.is_ascii_digit())
                && number.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ','))
}

impl Dragged {
    fn parse(item: &Value) -> Option<Self> {
        let (kind, path) = (item["kind"].as_str()?, item["path"].as_str()?);
        let name = Path::new(path).file_name()?.to_str()?;
        (matches!(kind, "file" | "directory")
            && path.starts_with('/')
            && dirs::typeable(path)
            && item["name"].as_str().is_none_or(|given| given == name))
        .then(|| Self { kind: kind.to_owned(), name: name.to_owned(), path: path.to_owned() })
    }
}

/// None when the reply is empty, leaves the shown folder or doesn't name the pressed row.
fn dragged_files(reply: &Value, rows: &BrowserRows) -> Option<Answer> {
    let items = reply["items"].as_array()?;
    let pressed = |item: &Value| {
        let name = item["name"].as_str().or_else(|| Path::new(item["path"].as_str()?).file_name()?.to_str());
        name.is_some_and(|name| rows.draws(name, item["kind"] == "directory"))
    };
    let shown = items.iter().all(|item| item["path"].as_str().is_some_and(|path| rows.holds(path)));
    (shown && items.iter().any(pressed)).then(|| {
        let files = (items.len() <= upload::MAX_BATCH_FILES)
            .then(|| items.iter().map(Dragged::parse).collect::<Option<Vec<_>>>())
            .flatten();
        files.map_or(Answer::Refused(NOT_INSERTED), Answer::Files)
    })
}

/// Cuts the middle of a long name, so its extension stays where there is room.
fn cut_middle(name: &str, mut fits: impl FnMut(&str) -> bool) -> String {
    if fits(name) {
        return name.to_owned();
    }
    let parts: Vec<&str> = name.graphemes(true).collect();
    let extension = Path::new(name).extension().and_then(|e| e.to_str()).map_or(0, |e| e.graphemes(true).count() + 1);
    let mut tail = parts.len() - (extension + 3).min(parts.len() / 2);
    let cut = |head: usize, tail: usize| format!("{}…{}", parts[..head].concat(), parts[tail..].concat());
    while tail < parts.len() && !fits(&cut(0, tail)) {
        tail += 1;
    }
    let (mut fit, mut over) = (0, tail);
    while over - fit > 1 {
        let head = usize::midpoint(fit, over);
        if fits(&cut(head, tail)) { fit = head } else { over = head }
    }
    cut(fit, tail)
}

fn chip(files: &[Dragged], fits: impl FnMut(&str) -> bool) -> (IconName, String) {
    match files {
        [file] => {
            let icon = if file.kind == "directory" { IconName::Folder } else { IconName::File };
            (icon, cut_middle(&file.name, fits))
        }
        files => (IconName::Layers2, format!("{} items", files.len())),
    }
}

fn left_up(position: Point<Pixels>) -> MouseUpEvent {
    MouseUpEvent { button: MouseButton::Left, position, ..Default::default() }
}

impl Workspace {
    /// Whether a press on this pane could start a file drag.
    pub(crate) fn drags_files(&self, ev: &MouseDownEvent, block: &str) -> bool {
        ev.button == MouseButton::Left
            && ev.click_count == 1
            && !ev.modifiers.modified()
            && self.surface.key.allows_stage_input()
            && self.file_pane_ready(block, true)
    }

    pub(crate) fn file_press(
        &self,
        at: Point<Pixels>,
        block: &str,
        cell: (u16, u16),
        cx: &Context<Self>,
    ) -> Option<FilePress> {
        Some(FilePress { source: self.file_pane(block, true, cx)?, cell, at, rows: self.browser_rows(block, cell.1)? })
    }

    /// Asks what the pressed row holds once Rex has the press, which selects that row.
    pub(crate) fn arm_file_drag(
        &mut self,
        FilePress { source, cell: (x, line), at, rows }: FilePress,
        delivered: impl Future<Output = bool> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let connection = self.accepted_epoch();
        let request = json!({"session_id": self.shown_id(), "block_id": source.target.pane.block,
            "args": {"at": {"x": x, "y": line}}});
        let (mut tx, rx) = oneshot::channel();
        self.rt.spawn(async move {
            let ask = async {
                anyhow::ensure!(delivered.await, "Rex didn't take the press");
                ctl.call_on_connection(connection, METHOD, request).await
            };
            let reply = tokio::select! { () = tx.closed() => return, reply = ask => reply };
            let _ = tx.send(reply);
        });
        let asked = cx.spawn(async move |this, cx| {
            if let Ok(reply) = rx.await {
                let _ = this.update(cx, |ws, cx| ws.take_dragged_files(reply, cx));
            }
        });
        self.surface.file_drag = Some(Box::new(FileDrag {
            source,
            press: at,
            pointer: at,
            line,
            rows,
            answer: Answer::Waiting,
            phase: Phase::Pressed,
            outline: None,
            timer: None,
            _asked: asked,
        }));
    }

    /// Whether a live pane on the server's own host can give files, as the focused browser, or take them.
    fn file_pane_ready(&self, block: &str, browser: bool) -> bool {
        let Some(raw) = self.snapshot().block(block).map(|b| b.raw()) else { return false };
        let role = if browser {
            raw["flavor"] == BROWSER && raw["drag"] == true && self.chosen_pane() == Some(block)
        } else {
            raw["flavor"] == session::SHELL_FLAVOR && raw["drop"].as_array().is_some_and(|kinds| !kinds.is_empty())
        };
        role && raw["host"].is_null()
            && self.file_drag_host().is_some_and(|host| raw["host_id"] == host)
            && self.terminals.follows(block)
            && !self.terminals.is_suppressed(block)
            && self.term_error(block).is_none()
    }

    fn file_pane(&self, block: &str, browser: bool, cx: &Context<Self>) -> Option<FilePane> {
        Some(FilePane {
            target: FileTarget::new(self, self.pane_paste_target(Some(block.to_owned()))?, cx),
            browser,
            bounds: self.painted_bounds(block)?,
            grid: self.terminals.get(block)?.grid_identity(),
        })
        .filter(|pane| pane.is_current(self))
    }

    fn browser_rows(&self, block: &str, line: u16) -> Option<BrowserRows> {
        let terminal = self.terminals.get(block)?.pane.terminal()?;
        BrowserRows::new(&links::row_text(terminal, line)?, &links::row_text(terminal, 0)?)
    }

    fn file_drag_current(&self, drag: &FileDrag) -> bool {
        !self.tiled_drag_obscured()
            && drag.source.is_current(self)
            && self.browser_rows(&drag.source.target.pane.block, drag.line).as_ref() == Some(&drag.rows)
            && match &drag.phase {
                Phase::Released { target, .. } => target.is_current(self),
                _ => true,
            }
    }

    /// A stream that closes or reopens ends the gesture, even if the pane is back before the next frame.
    pub(super) fn retire_file_drag(&mut self, removed: impl Fn(&str) -> bool) {
        if self.surface.file_drag.as_ref().is_some_and(|drag| {
            removed(&drag.source.target.pane.block)
                || matches!(&drag.phase, Phase::Released { target, .. } if removed(&target.target.pane.block))
        }) {
            self.cancel_file_drag();
        }
    }

    pub(crate) fn validate_file_drag(&mut self) {
        if self.surface.file_drag.as_ref().is_some_and(|drag| !self.file_drag_current(drag)) {
            self.cancel_file_drag();
        }
    }

    pub(crate) fn cancel_file_drag(&mut self) -> bool {
        let Some(drag) = self.surface.file_drag.take() else { return false };
        if let Phase::Held { other_button_released, .. } = drag.phase {
            self.surface.drag = None;
            self.suppress_left_drag_release(other_button_released);
        }
        true
    }

    fn take_dragged_files(&mut self, reply: anyhow::Result<Value>, cx: &mut Context<Self>) {
        cx.notify();
        let Some(drag) = &self.surface.file_drag else { return };
        let same = self.file_drag_current(drag);
        let answer = match reply {
            Ok(reply) => dragged_files(&reply, &drag.rows),
            Err(e) if control::is_unanswered(&e) => Some(Answer::Refused(TIMED_OUT)),
            Err(_) => Some(Answer::Refused(NOT_INSERTED)),
        };
        let Some(answer) = answer.filter(|_| same) else {
            self.cancel_file_drag();
            return;
        };
        let Some(mut drag) = self.surface.file_drag.take() else { return };
        match &drag.phase {
            Phase::Released { at, .. } if at.elapsed() >= FILE_DROP_GRACE => self.file_drag_notice(TIMED_OUT, cx),
            Phase::Released { target, .. } => self.finish_file_drop(target, &answer, cx),
            _ => {
                drag.answer = answer;
                drag.timer = None;
                self.surface.file_drag = Some(drag);
            }
        }
    }

    fn file_drag_timer(
        &mut self,
        wait: Duration,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let Some(drag) = &mut self.surface.file_drag else { return };
        drag.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |ws, cx| {
                then(ws, cx);
                cx.notify();
            });
        }));
    }

    fn lift_file_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(press) = self.surface.file_drag.as_ref().map(|drag| drag.press) else { return false };
        // The browser gets a whole click on the pressed row, wherever the drag ends.
        if !self.release_mouse_report(&left_up(press)) {
            self.surface.file_drag = None;
            return false;
        }
        self.surface.drag = Some(Drag::File);
        self.hover_link(None, false, cx);
        let Some(drag) = &mut self.surface.file_drag else { return false };
        drag.phase = Phase::Held { checking: false, other_button_released: false };
        if matches!(drag.answer, Answer::Waiting) {
            self.file_drag_timer(FILE_CHECK_DELAY, cx, |ws, _| {
                if let Some(Phase::Held { checking, .. }) = ws.surface.file_drag.as_mut().map(|drag| &mut drag.phase) {
                    *checking = true;
                }
            });
        }
        true
    }

    /// Returns whether the drag took the motion.
    pub(crate) fn move_file_drag(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        let left = ev.pressed_button == Some(MouseButton::Left);
        let Some(drag) = &mut self.surface.file_drag else { return false };
        match &mut drag.phase {
            Phase::Released { .. } => return false,
            Phase::Pressed if !left => {
                self.surface.file_drag = None;
                return false;
            }
            Phase::Pressed if !past_threshold(drag.press, ev.position) => return false,
            Phase::Pressed => {
                if !self.lift_file_drag(cx) {
                    return false;
                }
            }
            Phase::Held { other_button_released, .. } if left => *other_button_released = false,
            Phase::Held { other_button_released: true, .. } => {}
            Phase::Held { .. } => {
                self.cancel_file_drag();
                self.surface.left_drag_release = Some(ReleaseSuppression::Released);
                cx.notify();
                return false;
            }
        }
        if let Some(drag) = &mut self.surface.file_drag {
            drag.pointer = ev.position;
        }
        // Record the crossing now, so the next motion doesn't focus the pane under the pointer.
        self.hover_focus_moved(ev.position, true, true, cx);
        true
    }

    pub(crate) fn release_file_drag(
        &mut self,
        ev: &MouseUpEvent,
        stage_hovered: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = &mut self.surface.file_drag else { return false };
        let left = ev.button == MouseButton::Left;
        match &mut drag.phase {
            Phase::Held { other_button_released, .. } if !left => {
                *other_button_released = true;
                return true;
            }
            Phase::Held { .. } => {}
            Phase::Pressed if left && past_threshold(drag.press, ev.position) => {
                if !self.lift_file_drag(cx) {
                    return false;
                }
            }
            Phase::Pressed if left => {
                self.surface.file_drag = None;
                return false;
            }
            _ => return false,
        }
        self.hover_focus_moved(ev.position, true, true, cx);
        self.surface.drag = None;
        let Some(mut drag) = self.surface.file_drag.take() else { return true };
        let target = (window.is_window_active() && self.file_drag_current(&drag))
            .then(|| self.file_drop_shell(ev.position, stage_hovered, window))
            .flatten()
            .and_then(|(block, _)| self.file_pane(&block, false, cx));
        let Some(target) = target else { return true };
        if !matches!(drag.answer, Answer::Waiting) {
            self.finish_file_drop(&target, &drag.answer, cx);
            return true;
        }
        drag.pointer = ev.position;
        drag.phase = Phase::Released { at: Instant::now(), target: Box::new(target) };
        self.surface.file_drag = Some(drag);
        self.file_drag_timer(FILE_DROP_GRACE, cx, |ws, cx| {
            if ws.cancel_file_drag() {
                ws.file_drag_notice(TIMED_OUT, cx);
            }
        });
        true
    }

    /// Returns whether the press belonged to the drag and must go no further.
    pub(crate) fn press_during_file_drag(&mut self, button: MouseButton, cx: &mut Context<Self>) -> bool {
        let Some(drag) = &self.surface.file_drag else { return false };
        let held = matches!(drag.phase, Phase::Held { .. });
        let left = button == MouseButton::Left;
        let taken = !left && (held || button == MouseButton::Right && matches!(drag.phase, Phase::Released { .. }));
        if left && matches!(drag.phase, Phase::Pressed) {
            // The first press lost its release. The browser needs one before it can take another press.
            self.release_mouse_report(&left_up(drag.press));
        }
        if !held || left || button == MouseButton::Right {
            self.cancel_file_drag();
            cx.notify();
        }
        taken
    }

    pub(crate) fn scroll_during_file_drag(&mut self, cx: &mut Context<Self>) {
        if self.surface.file_drag.as_ref().is_some_and(|drag| !matches!(drag.phase, Phase::Held { .. })) {
            self.cancel_file_drag();
            cx.notify();
        }
    }

    /// Returns whether the drag took a key or committed text.
    pub(crate) fn input_during_file_drag(&mut self, escape: bool, cx: &mut Context<Self>) -> bool {
        let Some(drag) = &self.surface.file_drag else { return false };
        let held = matches!(drag.phase, Phase::Held { .. });
        let waiting = matches!(drag.phase, Phase::Released { .. });
        if !held || escape {
            self.cancel_file_drag();
            cx.notify();
        }
        held || waiting && escape
    }

    /// Whether input would land in a shell whose dropped path is unconfirmed. Unnamed input follows the focus.
    pub(crate) fn refuse_during_file_paste(&mut self, to: Option<&str>, cx: &mut Context<Self>) -> bool {
        let Some(paste) = &self.file_paste else { return false };
        let moving = self.pending_pane_focus().is_some_and(|focus| focus.block.is_none())
            || self.focus_order.pane_input_pending(self.accepted_epoch())
            || self.directional_holds.contains_key(&SurfaceKey::Main);
        let to = to.or_else(|| self.chosen_pane().filter(|_| !moving));
        if to.is_some_and(|block| block != paste.block) {
            return false;
        }
        self.file_paste_notice(cx);
        true
    }

    fn file_paste_notice(&mut self, cx: &mut Context<Self>) {
        if self.file_paste.as_mut().is_some_and(|paste| !std::mem::replace(&mut paste.noticed, true)) {
            self.file_drag_notice(IN_PROGRESS, cx);
        }
    }

    fn file_drag_notice(&mut self, notice: &'static str, cx: &mut Context<Self>) {
        self.toast = Some(Toast { accessible_message: Some(notice), ..Toast::message(notice, true) });
        cx.notify();
    }

    /// The shell whose body is under the pointer, if it takes files from this machine.
    fn file_drop_shell(&self, at: Point<Pixels>, hovered: bool, window: &Window) -> Option<(String, Bounds<Pixels>)> {
        let block = self.drop_pane_at(at, window).filter(|_| hovered && !self.over_folding_toolbar(at, window))?;
        let on_header = self.surface.placement.float_of(&block).map_or_else(
            || self.header_at(at).is_some(),
            |f| header::bar(float_drawn_bounds(f, &self.surface.painted, Point::default())).contains(&at),
        );
        let bounds = self.painted_bounds(&block).filter(|_| !on_header && self.file_pane_ready(&block, false))?;
        Some((block, bounds))
    }

    fn shell_takes(&self, block: &str, files: &[Dragged]) -> bool {
        self.snapshot()
            .block(block)
            .and_then(|b| b.raw()["drop"].as_array())
            .is_some_and(|kinds| files.iter().all(|file| kinds.iter().any(|kind| *kind == file.kind)))
    }

    fn finish_file_drop(&mut self, pane: &FilePane, answer: &Answer, cx: &mut Context<Self>) {
        match answer {
            _ if !pane.is_current(self) => {}
            Answer::Refused(notice) => self.file_drag_notice(notice, cx),
            Answer::Files(files) if self.shell_takes(&pane.target.pane.block, files) => {
                if self.file_paste.is_some() {
                    self.file_paste_notice(cx);
                } else {
                    self.paste_dragged_files(pane, files, cx);
                }
            }
            _ => {}
        }
    }

    fn paste_dragged_files(&mut self, pane: &FilePane, files: &[Dragged], cx: &mut Context<Self>) {
        let text: String = files.iter().map(|file| dirs::shell_word(&file.path) + " ").collect();
        let pane = &pane.target.pane;
        // A failed reservation has already been reported.
        let Some((mirror, reservation)) =
            self.terminals.get(&pane.block).zip(self.input.as_ref().and_then(|input| {
                input.reserve_paste_on_connection(pane.connection, &pane.session, &pane.block, false)
            }))
        else {
            return;
        };
        let Some(sent) = reservation.with_current_mode(&mirror.pane).and_then(|paste| paste.fill_owned(&text)) else {
            self.file_drag_notice(NOT_INSERTED, cx);
            return;
        };
        self.prepare_paste_input(pane, cx);
        let id = Arc::new(());
        self.file_paste = Some(FilePaste {
            id: id.clone(),
            session: pane.session.clone(),
            block: pane.block.clone(),
            noticed: false,
        });
        let tx = self.msg_tx.clone();
        self.rt.spawn(async move {
            let notice = match sent.await {
                Ok(OwnedWrite::Acknowledged) => None,
                Ok(OwnedWrite::Unconfirmed) => Some(UNCONFIRMED),
                // The channel closes only if the paste was never submitted.
                Ok(OwnedWrite::NotDelivered) | Err(_) => Some(NOT_INSERTED),
            };
            let _ = tx.send(Msg::FilePaste { id, notice });
        });
    }

    pub(super) fn finish_file_paste(&mut self, id: &Arc<()>, notice: Option<&'static str>, cx: &mut Context<Self>) {
        let answered = self.file_paste.take_if(|paste| Arc::ptr_eq(&paste.id, id));
        if let Some(notice) = notice.filter(|_| answered.is_some()) {
            self.file_drag_notice(notice, cx);
        }
    }

    /// Forgets a paste into a pane that has closed.
    pub(super) fn retire_file_paste(&mut self, session: &str, alive: impl Fn(&str) -> bool) {
        self.file_paste.take_if(|paste| paste.session == session && !alive(&paste.block));
    }

    /// Outlines the shell a release would type into. Returns whether it is still fading in.
    pub(crate) fn paint_file_drop(
        &mut self,
        floating: bool,
        (hovered, dark): (bool, bool),
        style: motion::Style,
        now: Instant,
        window: &mut Window,
    ) -> bool {
        let Some(drag) = &self.surface.file_drag else { return false };
        let target = match (&drag.phase, &drag.answer) {
            (Phase::Held { .. }, Answer::Files(files)) => self
                .file_drop_shell(drag.pointer, hovered, window)
                .filter(|(block, _)| self.shell_takes(block, files) && self.file_drag_current(drag)),
            _ => None,
        };
        let above = target.as_ref().is_some_and(|(block, _)| self.surface.placement.float_of(block).is_some());
        let Some(drag) = &mut self.surface.file_drag else { return false };
        let Some((block, bounds)) = target else {
            drag.outline = None;
            return false;
        };
        if above != floating {
            return false;
        }
        let (_, shown) = match drag.outline.take() {
            Some(outline) if outline.0 == block => drag.outline.insert(outline),
            _ => {
                let mut shown = Spring::new(0.0, motion::DRAG_PILL);
                shown.set(1.0);
                drag.outline.insert((block, shown))
            }
        };
        let ink = shown.step(style, now) * if dark { 1.0 } else { LIGHT_DROP_ALPHA };
        window.paint_quad(quad(
            bounds,
            px(RADIUS),
            transparent_black(),
            px(1.0),
            alpha(DROP_BLUE, ink),
            BorderStyle::Solid,
        ));
        !shown.settled()
    }

    pub(crate) fn file_drag_ghost(
        &self,
        theme: &Theme,
        frame_origin: Point<Pixels>,
        viewport: Size<Pixels>,
        window: &mut Window,
    ) -> Option<AnyElement> {
        let drag = self.surface.file_drag.as_ref()?;
        let at = drag.pointer - frame_origin;
        let content = match (&drag.phase, &drag.answer) {
            (Phase::Held { .. }, Answer::Files(files)) => {
                let room = ghost_position(at, viewport).3.as_f32() - 20.0 - COMPACT - ICON_GAP;
                let (icon, label) = chip(files, |name| text_width(window, name, 13.0, FontWeight::NORMAL) <= room);
                div()
                    .flex()
                    .items_center()
                    .gap(px(ICON_GAP))
                    .min_w_0()
                    .child(compact(icon))
                    .child(div().min_w_0().overflow_hidden().whitespace_nowrap().child(label))
            }
            (Phase::Held { checking: true, .. }, Answer::Waiting) | (Phase::Released { .. }, _) => {
                div().text_color(color(theme.muted)).child("Checking…")
            }
            _ => return None,
        };
        Some(ghost(theme, at, viewport, content))
    }
}

#[cfg(test)]
mod tests;
