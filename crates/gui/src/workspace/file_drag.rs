//! A same-host shell takes paths. Another host or a desktop app takes a copy.

mod cross;
mod export;
pub(super) use cross::CopyGuard;
use cross::{Machine, Release, Route};
use export::Export;
pub(super) use export::remote::{ExportDownload, Prepared, Ready};

use std::{
    future::Future,
    path::Path,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use rex_core::{control, paste, session, upload};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{
    Drag, Workspace,
    image_paste::{PasteContent, PasteTarget},
    insert_file::FileTarget,
    notifications::Toast,
    pane_gestures::ReleaseSuppression,
    tiled_drag::{DROP_BLUE, ghost, past_threshold},
};
use crate::{
    block_view::FILE_BROWSER,
    dirs, header,
    icons::{IconName, compact},
    links,
    motion::{self, Spring},
    stage::{RADIUS, float_drawn_bounds},
    theme::{Theme, alpha, color},
};

pub(super) const METHOD: &str = "com.superlogical.fs.drag";
pub(super) const MIN_REVISION: u64 = 55;
/// Quick replies would otherwise flash the chip.
const FILE_CHECK_DELAY: Duration = Duration::from_millis(150);
/// How long after the release a path may still arrive.
const FILE_DROP_GRACE: Duration = Duration::from_millis(500);
const LIGHT_DROP_ALPHA: f32 = 0.75;
const ICON_GAP: f32 = 6.0;

const TIMED_OUT: &str = "Drop timed out. Nothing inserted.";
const NOT_INSERTED: &str = "Couldn’t insert the paths.";

/// A browser row pressed while it still showed what was painted.
pub(crate) struct FilePress {
    source: FileTarget,
    machine: Machine,
    export: Option<Export>,
    cell: (u16, u16),
    at: Point<Pixels>,
    rows: BrowserRows,
}

pub struct FileDrag {
    source: FileTarget,
    machine: Machine,
    contents: Option<Vec<rex_core::fs_transfer::browser::Item>>,
    request: FileDropId,
    export: Option<Export>,
    grid: (u64, u64),
    press: Point<Pixels>,
    pointer: Point<Pixels>,
    line: u16,
    rows: BrowserRows,
    answer: Answer,
    phase: Phase,
    outline: DropOutline,
    timer: Option<Task<()>>,
    _asked: Task<()>,
}

/// The outline around the pane that would take a drop, which fades in as the drag reaches the pane.
#[derive(Default)]
pub(super) struct DropOutline(Option<(String, Spring)>);

impl DropOutline {
    /// Returns whether it is still fading in.
    pub(super) fn paint(
        &mut self,
        target: Option<(String, Bounds<Pixels>)>,
        dark: bool,
        style: motion::Style,
        now: Instant,
        window: &mut Window,
    ) -> bool {
        let Some((block, bounds)) = target else {
            self.0 = None;
            return false;
        };
        let (_, shown) = match self.0.take() {
            Some(outline) if outline.0 == block => self.0.insert(outline),
            _ => {
                let mut shown = Spring::new(0.0, motion::DRAG_PILL);
                shown.set(1.0);
                self.0.insert((block, shown))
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
}

enum Phase {
    Pressed,
    Held { checking: bool, other_button_released: bool },
    Released { at: Instant, release: Box<Release> },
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
#[derive(Clone, Debug, PartialEq, Eq)]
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
        let pressed = cells.as_str().strip_prefix(' ')?;
        // A scroll bar is in the last cell.
        let pressed = pressed.strip_suffix(['┃', '│']).unwrap_or(pressed);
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

    fn draws(&self, name: &str) -> bool {
        let name = as_drawn(name);
        let mut cells = self.pressed.chars();
        // An icon precedes the name.
        cells.next();
        let Some(cells) = cells.as_str().strip_prefix(' ') else { return false };
        cells.strip_prefix(name.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '/', '…']))
            || cells.split_once('…').is_some_and(|(shown, _)| !shown.is_empty() && name.starts_with(shown))
    }
}

fn as_drawn(name: &str) -> String {
    name.chars().map(|c| if c.is_control() { char::REPLACEMENT_CHARACTER } else { c }).collect()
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
        name.is_some_and(|name| rows.draws(name))
    };
    let shown = items.iter().all(|item| item["path"].as_str().is_some_and(|path| rows.holds(path)));
    (shown && items.iter().any(pressed)).then(|| {
        let files = (items.len() <= upload::MAX_BATCH_FILES)
            .then(|| items.iter().map(Dragged::parse).collect::<Option<Vec<_>>>())
            .flatten();
        files.map_or(Answer::Refused(NOT_INSERTED), Answer::Files)
    })
}

fn chip(files: &[Dragged]) -> (IconName, String) {
    match files {
        [file] => {
            let icon = if file.kind == "directory" { IconName::Folder } else { IconName::File };
            (icon, file.name.clone())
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
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<FilePress> {
        let source = self.file_target(block, true, cx)?;
        let export = Export::pressed(self, &source.pane, cell, window);
        let machine = Machine::at(self, block)?;
        Some(FilePress { source, machine, export, cell, at, rows: self.browser_rows(block, cell.1)? })
    }

    /// Asks what the pressed row holds once Rex has the press, which selects that row.
    pub(crate) fn arm_file_drag(
        &mut self,
        FilePress { source, machine, export, cell: (x, line), at, rows }: FilePress,
        delivered: impl Future<Output = bool> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let term = self.terminals.get(&source.pane.block);
        let Some((ctl, grid)) = self.installed_control().cloned().zip(term.map(|term| term.grid_identity())) else {
            return;
        };
        let connection = self.accepted_epoch();
        let request = json!({"session_id": self.shown_id(), "block_id": source.pane.block,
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
        let request = FileDropId::allocate();
        let asked = cx.spawn(async move |this, cx| {
            if let Ok(reply) = rx.await {
                let _ = this.update(cx, |ws, cx| ws.take_dragged_files(request, reply, cx));
            }
        });
        self.surface.file_drag = Some(Box::new(FileDrag {
            source,
            machine,
            contents: None,
            request,
            export,
            grid,
            press: at,
            pointer: at,
            line,
            rows,
            answer: Answer::Waiting,
            phase: Phase::Pressed,
            outline: DropOutline::default(),
            timer: None,
            _asked: asked,
        }));
    }

    /// Whether a live pane can give files, as the focused browser, or take them.
    fn file_pane_ready(&self, block: &str, browser: bool) -> bool {
        let Some(raw) = self.snapshot().block(block).map(|b| b.raw()) else { return false };
        let role = if browser {
            raw["flavor"] == FILE_BROWSER && raw["drag"] == true && self.chosen_pane() == Some(block)
        } else {
            (raw["flavor"] == session::SHELL_FLAVOR || raw["flavor"] == FILE_BROWSER)
                && raw["drop"].as_array().is_some_and(|kinds| !kinds.is_empty())
        };
        role && Machine::at(self, block).is_some()
            && self.terminals.follows(block)
            && !self.terminals.is_suppressed(block)
            && self.term_error(block).is_none()
            && self.pane_availability(block).is_none()
    }

    fn file_target_current(&self, target: &FileTarget, browser: bool) -> bool {
        self.file_pane_ready(&target.pane.block, browser) && target.is_current_drop(self)
    }

    fn file_target(&self, block: &str, browser: bool, cx: &Context<Self>) -> Option<FileTarget> {
        let target = FileTarget::new(self, self.pane_paste_target(Some(block.to_owned()))?, cx);
        self.file_target_current(&target, browser).then_some(target)
    }

    fn browser_rows(&self, block: &str, line: u16) -> Option<BrowserRows> {
        let terminal = self.terminals.get(block)?.pane.terminal()?;
        BrowserRows::new(&links::row_text(terminal, line)?, &links::row_text(terminal, 0)?)
    }

    fn file_drag_current(&self, drag: &FileDrag) -> bool {
        let block = &drag.source.pane.block;
        !self.tiled_drag_obscured()
            && self.file_target_current(&drag.source, true)
            && Machine::at(self, block).as_ref() == Some(&drag.machine)
            && self.terminals.get(block).is_some_and(|term| term.grid_identity() == drag.grid)
            && self.browser_rows(block, drag.line).as_ref() == Some(&drag.rows)
            && match &drag.phase {
                Phase::Released { release, .. } => {
                    self.file_target_current(&release.target, false)
                        && Route::to(self, &drag.machine, &release.target.pane.block).as_ref() == Some(&release.route)
                }
                _ => true,
            }
    }

    /// A stream that closes or reopens ends the gesture, even if the pane is back before the next frame.
    pub(super) fn retire_file_drag(&mut self, removed: impl Fn(&str) -> bool) {
        if let Some(copy) = self.file_transfer.inspecting_copy.upgrade() {
            copy.retire_removed(&removed);
        }
        if self.surface.file_drag.as_ref().is_some_and(|drag| {
            removed(&drag.source.pane.block)
                || matches!(&drag.phase, Phase::Released { release, .. } if removed(&release.target.pane.block))
        }) {
            self.cancel_file_drag();
        }
    }

    pub(crate) fn validate_file_drag(&mut self) {
        self.check_staged_copy();
        let Some(drag) = &self.surface.file_drag else { return };
        if !self.file_drag_current(drag) {
            self.cancel_file_drag();
        } else if drag.export.as_ref().is_some_and(|export| !export.current(self, drag))
            && let Some(drag) = &mut self.surface.file_drag
        {
            drag.export = None;
        }
    }

    /// Sends a released drop once Rex has answered and confirmed that the browser has the focus.
    pub(crate) fn settle_file_drag(&mut self, cx: &mut Context<Self>) {
        self.validate_file_drag();
        // Rex can refuse the browser's focus while this runs, so only the shown view counts as proof.
        let browser = self.main_focused_block().map(str::to_owned);
        let settled = self.pending_pane_focus().is_none() && !self.displayed.awaiting_view_paint();
        let Some(drag) = self.surface.file_drag.take_if(|drag| {
            settled
                && browser.as_deref() == Some(&*drag.source.pane.block)
                && matches!(drag.phase, Phase::Released { .. })
                && !matches!(drag.answer, Answer::Waiting)
        }) else {
            return;
        };
        self.finish_file_release(*drag, cx);
    }

    pub(crate) fn leave_file_drag(&mut self, button: Option<MouseButton>) -> bool {
        // X11 sends Leave before the grabbed motion that can start a native file copy.
        if button == Some(MouseButton::Left)
            && self
                .surface
                .file_drag
                .as_ref()
                .is_some_and(|drag| matches!(drag.phase, Phase::Held { .. }) && drag.export.is_some())
        {
            return false;
        }
        self.cancel_file_drag()
    }

    pub(crate) fn cancel_file_drag(&mut self) -> bool {
        let Some(drag) = self.surface.file_drag.take() else { return false };
        if let Phase::Held { other_button_released, .. } = drag.phase {
            self.surface.drag = None;
            self.suppress_left_drag_release(other_button_released);
        }
        true
    }

    fn take_dragged_files(&mut self, request: FileDropId, reply: anyhow::Result<Value>, cx: &mut Context<Self>) {
        let Some(drag) = self.surface.file_drag.as_ref().filter(|drag| drag.request == request) else { return };
        cx.notify();
        let same = self.file_drag_current(drag);
        let answer = match &reply {
            Ok(reply) => dragged_files(reply, &drag.rows),
            Err(e) if control::is_unanswered(e) => Some(Answer::Refused(TIMED_OUT)),
            Err(_) => Some(Answer::Refused(NOT_INSERTED)),
        };
        let Some(answer) = answer.filter(|_| same) else {
            self.cancel_file_drag();
            return;
        };
        let contents = reply.as_ref().ok().and_then(|reply| self.copy_items(drag, &answer, reply));
        if let Some(drag) = &mut self.surface.file_drag {
            drag.contents = contents;
            drag.answer = answer;
            if let Some(export) = &mut drag.export {
                export.named(reply.as_ref().ok(), &drag.rows);
            }
            if !matches!(drag.phase, Phase::Released { .. }) {
                drag.timer = None;
            }
        }
        self.check_file_export(cx);
        self.settle_file_drag(cx);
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
    pub(crate) fn move_file_drag(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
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
                if Bounds::new(Point::default(), window.viewport_size()).contains(&ev.position) {
                    self.check_file_export(cx);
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
        if left && !Bounds::new(Point::default(), window.viewport_size()).contains(&ev.position) {
            self.offer_file_copy(window, cx);
        }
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
            .then(|| self.file_drop_pane(ev.position, stage_hovered, window))
            .flatten()
            .and_then(|(block, _)| self.file_target(&block, false, cx));
        let Some(target) = target else { return true };
        drag.pointer = ev.position;
        drag.export = None;
        let Some(route) = Route::to(self, &drag.machine, &target.pane.block) else { return true };
        let release = Box::new(Release { target, route });
        drag.phase = Phase::Released { at: cx.background_executor().now(), release };
        self.surface.file_drag = Some(drag);
        self.settle_file_drag(cx);
        self.file_drag_timer(FILE_DROP_GRACE, cx, |ws, cx| {
            ws.validate_file_drag();
            if ws.cancel_file_drag() {
                ws.file_drag_notice(TIMED_OUT, cx);
            }
        });
        if let Some(mut focus) = self.pending_pane_focus().map(|focus| focus.revision.clone()) {
            // The reply can come after the view that shows the new focus.
            cx.spawn(async move |this, cx| {
                let _ = focus.changed().await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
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

    fn file_drag_notice(&mut self, notice: &'static str, cx: &mut Context<Self>) {
        self.toast = Some(Toast { accessible_message: Some(notice), ..Toast::message(notice, true) });
        cx.notify();
    }

    /// Only a pane body can take a drop, never a header or an overlapping toolbar.
    fn file_drop_pane(&self, at: Point<Pixels>, hovered: bool, window: &Window) -> Option<(String, Bounds<Pixels>)> {
        let block = self.drop_pane_at(at, window).filter(|_| hovered && !self.over_folding_toolbar(at, window))?;
        let on_header = self.surface.placement.float_of(&block).map_or_else(
            || self.header_at(at).is_some(),
            |f| header::bar(float_drawn_bounds(f, &self.surface.painted, Point::default())).contains(&at),
        );
        let bounds = self.painted_bounds(&block).filter(|_| !on_header && self.file_pane_ready(&block, false))?;
        if self.snapshot().block(&block)?.raw()["flavor"] == FILE_BROWSER {
            // A browser's open folder may have changed since its last paint.
            self.surface.painted_grids.get(&block)?.listed_cell(self.terminals.get(&block)?, at)?;
        }
        Some((block, bounds))
    }

    fn pane_takes(&self, block: &str, files: &[Dragged]) -> bool {
        self.snapshot()
            .block(block)
            .and_then(|b| b.raw()["drop"].as_array())
            .is_some_and(|kinds| files.iter().all(|file| kinds.iter().any(|kind| *kind == file.kind)))
    }

    /// A paste sent in pieces could leave half a path at the prompt. None without a connection.
    pub(super) fn fits_one_paste(&self, pane: &PasteTarget, text: &str) -> Option<bool> {
        let room = paste::budget(self.installed_control()?, &pane.session, &pane.block)?;
        Some(paste::pieces(text, true, room).len() == 1)
    }

    /// Queues the paths behind earlier input, as for a pasted clipboard. None when nothing was queued.
    fn paste_dragged_files(&mut self, pane: &PasteTarget, files: &[Dragged], cx: &mut Context<Self>) -> Option<()> {
        let text: String = files.iter().map(|file| dirs::shell_word(&file.path) + " ").collect();
        if !self.fits_one_paste(pane, &text)? {
            return None;
        }
        let submitted = self.input.as_ref()?.submissions();
        self.queue_pane_paste(Some(pane.block.clone()), PasteContent::Text(text), cx);
        (self.input.as_ref()?.submissions() != submitted).then_some(())
    }

    /// Outlines the release target. Returns whether it is still fading in.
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
            (Phase::Held { .. }, Answer::Files(files)) => {
                self.file_drop_pane(drag.pointer, hovered, window).filter(|(block, _)| {
                    self.pane_takes(block, files)
                        && self.file_drag_current(drag)
                        && Route::to(self, &drag.machine, block).is_some_and(|route| route.accepts(drag))
                })
            }
            _ => None,
        };
        let above = target.as_ref().is_some_and(|(block, _)| self.surface.placement.float_of(block).is_some());
        let Some(drag) = &mut self.surface.file_drag else { return false };
        (target.is_none() || above == floating) && drag.outline.paint(target, dark, style, now, window)
    }

    pub(crate) fn file_drag_ghost(
        &self,
        theme: &Theme,
        frame_origin: Point<Pixels>,
        viewport: Size<Pixels>,
    ) -> Option<AnyElement> {
        let drag = self.surface.file_drag.as_ref()?;
        let at = drag.pointer - frame_origin;
        let content = match (&drag.phase, &drag.answer) {
            (Phase::Held { .. }, Answer::Files(files)) => {
                let (icon, label) = chip(files);
                let label = div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis_middle().child(label);
                div().flex().items_center().gap(px(ICON_GAP)).min_w_0().child(compact(icon)).child(label)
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
