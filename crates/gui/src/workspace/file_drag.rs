//! Dragging a path from Rex's file browser into a shell in the same tab. Rex names the path.

use std::{
    future::Future,
    path::Path,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use rex_core::{control, input::PasteWrite, paste, session, upload};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use unicode_segmentation::UnicodeSegmentation as _;

use super::{
    Drag, Msg, Workspace,
    insert_file::FileTarget,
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
const MIN_REVISION: u64 = 55;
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

#[derive(Default)]
pub struct FileDrags {
    drag: Option<Box<FileDrag>>,
    /// The shell whose paste Rex hasn't answered yet.
    pasting: Option<String>,
}

struct FileDrag {
    source: FileTarget,
    bounds: Bounds<Pixels>,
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
    Released { at: Instant, target: Box<FileTarget> },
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
    pressed: String,
    first: String,
}

impl BrowserRows {
    fn new(pressed: &str, first: &str) -> Option<Self> {
        let mut cells = pressed.chars();
        // The selection marker is in the first cell.
        cells.next();
        let pressed = cells.as_str().strip_prefix(' ')?.trim_end_matches([' ', '┃', '│']);
        let digits = |c: char| c.is_ascii_digit();
        let first = first.trim_end();
        let first = first
            .rsplit_once('/')
            .filter(|(_, total)| !total.is_empty() && total.chars().all(digits))
            .map(|(head, total)| (head.trim_end_matches(digits), total))
            // The counter's first number is the selected row's.
            .filter(|(head, _)| head.ends_with(' '))
            .map_or_else(|| first.to_owned(), |(head, total)| format!("{} /{total}", head.trim_end()));
        (!pressed.is_empty()).then(|| Self { pressed: pressed.to_owned(), first })
    }

    fn draws(&self, name: &str, folder: bool) -> bool {
        // Wide, combining and right-to-left names can be drawn in ways this can't predict.
        if name.chars().any(|c| c >= '\u{300}' || c == '\u{ad}') {
            return true;
        }
        let drawn: String = name
            .chars()
            .map(|c| if c.is_control() { char::REPLACEMENT_CHARACTER } else { c })
            .chain(folder.then_some('/'))
            .collect();
        let mut cells = self.pressed.chars();
        // An icon precedes the name.
        cells.next();
        let Some(cells) = cells.as_str().strip_prefix(' ') else { return false };
        let columns = |rest: &str| {
            rest.is_empty()
                || rest.starts_with("  ") && rest.trim_start().starts_with(|c: char| c == '-' || c.is_ascii_digit())
        };
        cells.strip_prefix(&drawn).is_some_and(columns)
            || cells.split_once('…').is_some_and(|(head, rest)| {
                !head.is_empty()
                    && head.len() < drawn.len()
                    && drawn.starts_with(head)
                    && columns(rest.strip_prefix('/').unwrap_or(rest))
            })
    }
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

/// None when the reply is empty or doesn't name the pressed row.
fn dragged_files(reply: &Value, rows: &BrowserRows) -> Option<Answer> {
    let items = reply["items"].as_array()?;
    let pressed = |item: &Value| {
        let name = item["name"].as_str().or_else(|| Path::new(item["path"].as_str()?).file_name()?.to_str());
        name.is_some_and(|name| rows.draws(name, item["kind"] == "directory"))
    };
    items.iter().any(pressed).then(|| {
        let files = (items.len() <= upload::MAX_BATCH_FILES)
            .then(|| items.iter().map(Dragged::parse).collect::<Option<Vec<_>>>())
            .flatten();
        files.map_or(Answer::Refused(NOT_INSERTED), Answer::Files)
    })
}

/// Cuts the middle of a long name, so its extension stays.
fn cut_middle(name: &str, mut fits: impl FnMut(&str) -> bool) -> String {
    if fits(name) {
        return name.to_owned();
    }
    let parts: Vec<&str> = name.graphemes(true).collect();
    let extension = Path::new(name).extension().and_then(|e| e.to_str()).map_or(0, |e| e.graphemes(true).count() + 1);
    let tail = parts.len() - (extension + 3).min(parts.len() / 2);
    let cut = |head: usize| format!("{}…{}", parts[..head].concat(), parts[tail..].concat());
    let (mut fit, mut over) = (0, tail);
    while over - fit > 1 {
        let head = usize::midpoint(fit, over);
        if fits(&cut(head)) { fit = head } else { over = head }
    }
    cut(fit)
}

impl Workspace {
    /// Asks what the pressed row holds once Rex has the press, which selects that row.
    pub(crate) fn arm_file_drag(
        &mut self,
        ev: &MouseDownEvent,
        block: &str,
        (x, y): (i32, i32),
        delivered: Option<impl Future<Output = bool> + Send + 'static>,
        cx: &mut Context<Self>,
    ) {
        if ev.button != MouseButton::Left
            || ev.click_count != 1
            || ev.modifiers.modified()
            || !self.surface.key.allows_stage_input()
            || self.current_control_revision().is_none_or(|revision| revision < MIN_REVISION)
            || !self
                .snapshot()
                .block(block)
                .is_some_and(|b| b.raw()["flavor"] == BROWSER && b.raw()["drag"] == true && self.on_file_host(b.raw()))
        {
            return;
        }
        let (Ok(x), Ok(line)) = (u16::try_from(x), u16::try_from(y)) else { return };
        let Some((delivered, ctl)) = delivered.zip(self.installed_control().cloned()) else { return };
        let Some((rows, bounds)) = self.browser_rows(block, line).zip(self.painted_bounds(block)) else { return };
        let Some(source) = self.file_drop_pin(block, cx) else { return };
        let connection = self.accepted_epoch();
        let request = json!({"session_id": self.shown_id(), "block_id": block, "args": {"at": {"x": x, "y": line}}});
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
        self.surface.file_drag.drag = Some(Box::new(FileDrag {
            source,
            bounds,
            press: ev.position,
            pointer: ev.position,
            line,
            rows,
            answer: Answer::Waiting,
            phase: Phase::Pressed,
            outline: None,
            timer: None,
            _asked: asked,
        }));
    }

    fn on_file_host(&self, block: &Value) -> bool {
        block["host"].is_null() && self.file_drag_host().is_some_and(|host| block["host_id"] == host)
    }

    fn browser_rows(&self, block: &str, line: u16) -> Option<BrowserRows> {
        let terminal = self.terminals.get(block)?.pane.terminal()?;
        BrowserRows::new(&links::row_text(terminal, line)?, &links::row_text(terminal, 0)?)
    }

    fn file_drop_pin(&self, block: &str, cx: &Context<Self>) -> Option<FileTarget> {
        let pane = self.pane_paste_target(Some(block.to_owned()))?;
        Some(FileTarget::new(self, pane, cx)).filter(|target| target.is_current_drop(self))
    }

    fn file_drag_current(&self, drag: &FileDrag) -> bool {
        !self.tiled_drag_obscured()
            && drag.source.is_current_drop(self)
            && self.painted_bounds(&drag.source.pane.block) == Some(drag.bounds)
            && match &drag.phase {
                Phase::Released { target, .. } => target.is_current_drop(self),
                _ => true,
            }
    }

    pub(crate) fn validate_file_drag(&mut self) {
        if self.surface.file_drag.drag.as_ref().is_some_and(|drag| !self.file_drag_current(drag)) {
            self.cancel_file_drag();
        }
    }

    pub(crate) fn cancel_file_drag(&mut self) -> bool {
        let Some(drag) = self.surface.file_drag.drag.take() else { return false };
        if let Phase::Held { other_button_released, .. } = drag.phase {
            self.surface.drag = None;
            self.suppress_left_drag_release(other_button_released);
        }
        true
    }

    fn take_dragged_files(&mut self, reply: anyhow::Result<Value>, cx: &mut Context<Self>) {
        cx.notify();
        let Some(drag) = &self.surface.file_drag.drag else { return };
        let same = self.file_drag_current(drag)
            && self.browser_rows(&drag.source.pane.block, drag.line).as_ref() == Some(&drag.rows);
        let answer = match reply {
            Ok(reply) => dragged_files(&reply, &drag.rows),
            Err(e) if control::is_unanswered(&e) => Some(Answer::Refused(TIMED_OUT)),
            Err(_) => Some(Answer::Refused(NOT_INSERTED)),
        };
        let Some(answer) = answer.filter(|_| same) else {
            self.cancel_file_drag();
            return;
        };
        let Some(mut drag) = self.surface.file_drag.drag.take() else { return };
        match &drag.phase {
            Phase::Released { at, .. } if at.elapsed() >= FILE_DROP_GRACE => self.file_drag_notice(TIMED_OUT, cx),
            Phase::Released { target, .. } => self.finish_file_drop(target, &answer, cx),
            _ => {
                drag.answer = answer;
                self.surface.file_drag.drag = Some(drag);
            }
        }
    }

    fn file_drag_timer(
        &mut self,
        wait: Duration,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let Some(drag) = &mut self.surface.file_drag.drag else { return };
        drag.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |ws, cx| {
                then(ws, cx);
                cx.notify();
            });
        }));
    }

    fn lift_file_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(press) = self.surface.file_drag.drag.as_ref().map(|drag| drag.press) else { return false };
        // The browser gets a whole click on the pressed row, wherever the drag ends.
        let click = MouseUpEvent { button: MouseButton::Left, position: press, ..Default::default() };
        if !self.release_mouse_report(&click) {
            self.surface.file_drag.drag = None;
            return false;
        }
        self.surface.drag = Some(Drag::File);
        if let Some(drag) = &mut self.surface.file_drag.drag {
            drag.phase = Phase::Held { checking: false, other_button_released: false };
        }
        self.hover_link(None, false, cx);
        self.file_drag_timer(FILE_CHECK_DELAY, cx, |ws, _| {
            if let Some(Phase::Held { checking, .. }) = ws.surface.file_drag.drag.as_mut().map(|drag| &mut drag.phase) {
                *checking = true;
            }
        });
        true
    }

    /// Returns whether the drag, or a press that may become one, took the motion.
    pub(crate) fn move_file_drag(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        let left = ev.pressed_button == Some(MouseButton::Left);
        let Some(drag) = &mut self.surface.file_drag.drag else { return false };
        match &mut drag.phase {
            Phase::Released { .. } => return false,
            Phase::Pressed if !left => {
                self.surface.file_drag.drag = None;
                return false;
            }
            Phase::Pressed if !past_threshold(drag.press, ev.position) => return true,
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
        if let Some(drag) = &mut self.surface.file_drag.drag {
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
        let Some(drag) = &mut self.surface.file_drag.drag else { return false };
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
                self.surface.file_drag.drag = None;
                return false;
            }
            _ => return false,
        }
        self.hover_focus_moved(ev.position, true, true, cx);
        self.surface.drag = None;
        let Some(mut drag) = self.surface.file_drag.drag.take() else { return true };
        let target = (window.is_window_active() && self.file_drag_current(&drag))
            .then(|| self.file_drop_shell(ev.position, stage_hovered, window))
            .flatten()
            .and_then(|(block, _)| self.file_drop_pin(&block, cx));
        let Some(target) = target else { return true };
        if !matches!(drag.answer, Answer::Waiting) {
            self.finish_file_drop(&target, &drag.answer, cx);
            return true;
        }
        drag.pointer = ev.position;
        drag.phase = Phase::Released { at: Instant::now(), target: Box::new(target) };
        self.surface.file_drag.drag = Some(drag);
        self.file_drag_timer(FILE_DROP_GRACE, cx, |ws, cx| {
            if ws.cancel_file_drag() {
                ws.file_drag_notice(TIMED_OUT, cx);
            }
        });
        true
    }

    /// Returns whether the press belonged to the drag and must go no further.
    pub(crate) fn press_during_file_drag(&mut self, button: MouseButton, cx: &mut Context<Self>) -> bool {
        let Some(drag) = &self.surface.file_drag.drag else { return false };
        let held = matches!(drag.phase, Phase::Held { .. });
        let waiting = matches!(drag.phase, Phase::Released { .. });
        if !held || button == MouseButton::Right {
            self.cancel_file_drag();
            cx.notify();
        }
        held || waiting && button == MouseButton::Right
    }

    pub(crate) fn scroll_during_file_drag(&mut self, cx: &mut Context<Self>) {
        if self.surface.file_drag.drag.as_ref().is_some_and(|drag| !matches!(drag.phase, Phase::Held { .. })) {
            self.cancel_file_drag();
            cx.notify();
        }
    }

    /// Returns whether the drag or its paste took a key or committed text.
    pub(crate) fn input_during_file_drag(&mut self, escape: bool, to_pane: bool, cx: &mut Context<Self>) -> bool {
        if let Some(drag) = &self.surface.file_drag.drag {
            let held = matches!(drag.phase, Phase::Held { .. });
            let waiting = matches!(drag.phase, Phase::Released { .. });
            if !held || escape {
                self.cancel_file_drag();
                cx.notify();
            }
            if held || waiting && escape {
                return true;
            }
        }
        let pasting = self.surface.file_drag.pasting.as_deref();
        let refused = to_pane && pasting.is_some() && pasting == self.chosen_pane();
        if refused {
            self.file_drag_notice(IN_PROGRESS, cx);
        }
        refused
    }

    fn file_drag_notice(&mut self, notice: &'static str, cx: &mut Context<Self>) {
        self.toast(notice, true);
        cx.notify();
    }

    /// The shell whose body is under the pointer, if it takes files from this machine.
    fn file_drop_shell(&self, at: Point<Pixels>, hovered: bool, window: &Window) -> Option<(String, Bounds<Pixels>)> {
        let block = self.drop_pane_at(at, window).filter(|_| hovered && !self.over_folding_toolbar(at, window))?;
        let on_header = self.surface.placement.float_of(&block).map_or_else(
            || self.header_at(at).is_some(),
            |f| header::bar(float_drawn_bounds(f, &self.surface.painted, Point::default())).contains(&at),
        );
        let raw = self.snapshot().block(&block)?.raw();
        (!on_header
            && raw["flavor"] == session::SHELL_FLAVOR
            && raw["drop"].as_array().is_some_and(|kinds| !kinds.is_empty())
            && self.on_file_host(raw)
            && !self.terminals.is_suppressed(&block))
        .then_some(())?;
        let bounds = self.painted_bounds(&block)?;
        Some((block, bounds))
    }

    fn shell_takes(&self, block: &str, files: &[Dragged]) -> bool {
        self.snapshot()
            .block(block)
            .and_then(|b| b.raw()["drop"].as_array())
            .is_some_and(|kinds| files.iter().all(|file| kinds.iter().any(|kind| *kind == file.kind)))
    }

    fn finish_file_drop(&mut self, target: &FileTarget, answer: &Answer, cx: &mut Context<Self>) {
        let block = &target.pane.block;
        let notice = match answer {
            _ if !target.is_current_drop(self) => return,
            Answer::Refused(notice) => notice,
            Answer::Files(files) if self.shell_takes(block, files) => {
                if self.surface.file_drag.pasting.as_ref() == Some(block) {
                    IN_PROGRESS
                } else if self.paste_dragged_files(target, files, cx).is_some() {
                    return;
                } else {
                    NOT_INSERTED
                }
            }
            _ => return,
        };
        self.file_drag_notice(notice, cx);
    }

    fn paste_dragged_files(&mut self, target: &FileTarget, files: &[Dragged], cx: &mut Context<Self>) -> Option<()> {
        let text: String = files.iter().map(|file| dirs::shell_word(&file.path) + " ").collect();
        let pane = &target.pane;
        let mirror = &self.terminals.get(&pane.block)?.pane;
        let input = self.input.as_ref()?;
        let mut reservation = input
            .reserve_paste_on_connection(pane.connection, &pane.session, &pane.block, false)?
            .with_current_mode(mirror)?;
        let room = paste::budget(self.installed_control()?, &pane.session, &pane.block)?;
        // A paste sent in pieces could leave half a path at the prompt.
        if paste::pieces(&text, reservation.bracketed(), room).len() != 1 {
            return None;
        }
        let done = reservation.completion();
        let sent = reservation.fill_with_receipt(&text)?;
        self.prepare_paste_input(pane, cx);
        let block = pane.block.clone();
        self.surface.file_drag.pasting = Some(block.clone());
        let tx = self.msg_tx.clone();
        self.rt.spawn(async move {
            let notice = match done.await {
                Ok(PasteWrite::Acknowledged) => None,
                _ if sent.await.is_ok() => Some(UNCONFIRMED),
                _ => Some(NOT_INSERTED),
            };
            let _ = tx.send(Msg::FilePaste { block, notice });
        });
        Some(())
    }

    pub(super) fn finish_file_paste(&mut self, block: &str, notice: Option<&'static str>, cx: &mut Context<Self>) {
        self.surface.file_drag.pasting.take_if(|pasting| pasting == block);
        if let Some(notice) = notice {
            self.file_drag_notice(notice, cx);
        }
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
        let Some(drag) = &self.surface.file_drag.drag else { return false };
        let target = match (&drag.phase, &drag.answer) {
            (Phase::Held { .. }, Answer::Files(files)) => self
                .file_drop_shell(drag.pointer, hovered, window)
                .filter(|(block, _)| self.shell_takes(block, files) && self.file_drag_current(drag)),
            _ => None,
        };
        let above = target.as_ref().is_some_and(|(block, _)| self.surface.placement.float_of(block).is_some());
        let Some(drag) = &mut self.surface.file_drag.drag else { return false };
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
        let drag = self.surface.file_drag.drag.as_ref()?;
        let at = drag.pointer - frame_origin;
        let content = match (&drag.phase, &drag.answer) {
            (Phase::Held { .. }, Answer::Files(files)) => {
                let (icon, label) = match files.as_slice() {
                    [file] => {
                        let room = ghost_position(at, viewport).3.as_f32() - 20.0 - COMPACT - ICON_GAP;
                        let name =
                            cut_middle(&file.name, |name| text_width(window, name, 13.0, FontWeight::NORMAL) <= room);
                        (if file.kind == "directory" { IconName::Folder } else { IconName::File }, name)
                    }
                    files => (IconName::Layers2, format!("{} items", files.len())),
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(ICON_GAP))
                    .child(compact(icon))
                    .child(div().whitespace_nowrap().child(label))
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
