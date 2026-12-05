//! Explicit, local consent for copying between rex-tui's machine and Rex.

use std::{path::PathBuf, sync::Arc};

use anyhow::{Context, Result, anyhow, bail, ensure};
use crossterm::{
    cursor::SetCursorStyle,
    event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    style::Color,
};
use rex_core::{
    control::Control,
    fs_transfer::{self, BlockCleanup, LIMITS, MIN_REVISION, Phase, Progress, Target, TransferCommit, UploadPlan},
    session::{
        self,
        create::{Create, NewBlock, unconfirmed_create_method},
    },
};
use serde_json::{Value, json};
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use super::{App, CONNECTION_CHANGED, Overlay};
use crate::{
    frame::{Cell, CursorState, Frame},
    input::InputTarget,
    layout::Rect,
    text_edit, ui,
};

const PATH_LIMIT: usize = 4096;
const LOCAL: &str = "Local paths are on the machine running rex-tui.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    Upload,
    Download,
}

impl Direction {
    fn title(self) -> &'static str {
        match self {
            Self::Upload => "Upload",
            Self::Download => "Download",
        }
    }

    fn confirmation(self) -> &'static str {
        match self {
            Self::Upload => "Confirm upload",
            Self::Download => "Confirm download",
        }
    }
}

#[derive(Debug)]
struct Binding {
    connection: u64,
    session: String,
    pane: Option<String>,
}

pub(super) struct Draft {
    direction: Direction,
    binding: Binding,
    local: Option<PathBuf>,
    text: String,
    error: Option<String>,
}

impl Draft {
    fn append(&mut self, text: &str) {
        let error = if text.chars().any(char::is_control) {
            "Paths must be a single line without control characters."
        } else if self.text.len().saturating_add(text.len()) > PATH_LIMIT {
            "The path is too long."
        } else {
            self.text.push_str(text);
            self.error = None;
            return;
        };
        self.error = Some(error.into());
    }

    fn label(&self) -> &'static str {
        match (self.direction, self.local.is_some()) {
            (Direction::Upload, false) => "Local source file or folder",
            (Direction::Download, false) => "Local destination folder",
            (Direction::Upload, true) => "Rex server destination folder",
            (Direction::Download, true) => "Rex server source file or folder",
        }
    }
}

#[derive(Debug)]
pub(super) struct Offer {
    direction: Direction,
    binding: Binding,
    local: PathBuf,
    remote_dir: String,
    name: String,
}

impl Offer {
    fn remote_path(&self) -> String {
        joined(&self.remote_dir, &self.name)
    }

    fn describe(&self, server: &str) -> Vec<String> {
        let local = self.local.display();
        let remote = self.remote_path();
        let mut rows = match self.direction {
            Direction::Upload => vec![format!("Local source   {local}"), format!("Server destination   {remote}")],
            Direction::Download => vec![format!("Server source   {remote}"), format!("Local destination   {local}")],
        };
        rows.push(format!("Rex server   {server}"));
        rows.push(String::new());
        rows.push(LOCAL.into());
        if self.direction == Direction::Upload {
            rows.push("Uploads refuse conflicts shown in the server listing. Rex can replace broken links or replace or merge entries added after the check.".into());
        } else {
            rows.push("If the local name exists, the download gets a numbered name.".into());
        }
        rows
    }
}

fn validate_path(path: &str) -> Result<()> {
    ensure!(!path.is_empty() && path.len() <= PATH_LIMIT, "Enter a path of at most {PATH_LIMIT} bytes.");
    ensure!(!path.chars().any(char::is_control), "Paths cannot contain control characters.");
    ensure!(!path.split('/').any(|part| part == ".."), "Parent directory (..) is forbidden. Enter the full path.");
    Ok(())
}

fn local_path(direction: Direction, input: &str) -> Result<PathBuf> {
    validate_path(input)?;
    let path = PathBuf::from(input);
    ensure!(path.is_absolute(), "Enter an absolute local path beginning with /.");
    if direction == Direction::Upload {
        let name =
            path.file_name().and_then(|name| name.to_str()).context("Enter a named file or folder to upload.")?;
        ensure!(!name.contains('\\'), "The upload name cannot contain a backslash.");
    }
    Ok(path)
}

fn joined(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

fn remote_path(input: &str, cwd: Option<&str>) -> Result<String> {
    validate_path(input)?;
    let path = if input.starts_with('/') {
        input.to_owned()
    } else {
        let cwd = cwd
            .filter(|path| path.starts_with('/'))
            .context("Pane folder unavailable. Enter an absolute server path.")?;
        joined(cwd, input)
    };
    validate_path(&path)?;
    ensure!(!path.contains('\\'), "Use / to separate folders in server paths.");
    // Keep the meaning of the typed path when passing it as working_dir.
    let parts: Vec<_> = path.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    Ok(format!("/{}", parts.join("/")))
}

async fn resolve(ctl: Control, draft: Draft) -> Result<Offer> {
    let Draft { direction, binding, local, text, .. } = draft;
    let local = local.expect("local path was entered");
    fs_transfer::check_support(&ctl, binding.connection).await?;
    let cwd = if !text.starts_with('/')
        && let Some(pane) = &binding.pane
    {
        session::block_cwd_on_connection(&ctl, binding.connection, &binding.session, pane).await
    } else {
        None
    };
    let remote = remote_path(&text, cwd.as_deref())?;
    let (remote_dir, name) = match direction {
        Direction::Upload => {
            let name = local.file_name().and_then(|name| name.to_str()).expect("entered a named UTF-8 path");
            (remote, name.to_owned())
        }
        Direction::Download => {
            let (parent, name) = remote.rsplit_once('/').expect("an absolute path");
            ensure!(!name.is_empty(), "Choose a file or named folder on the Rex server.");
            (if parent.is_empty() { "/" } else { parent }.to_owned(), name.to_owned())
        }
    };
    Ok(Offer { direction, binding, local, remote_dir, name })
}

#[derive(Default)]
pub(super) struct Review {
    offset: usize,
    at_end: bool,
}

impl Review {
    fn scroll(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up => self.offset = self.offset.saturating_sub(1),
            KeyCode::Down => self.offset = self.offset.saturating_add(1),
            KeyCode::Home => self.offset = 0,
            KeyCode::End => self.offset = usize::MAX,
            _ => return,
        }
        self.at_end = false;
    }
}

pub(super) enum Panel {
    Paths(Draft),
    Resolving(Direction, JoinHandle<Result<Offer>>),
    Confirm(Offer, Review),
    Details(Review),
}

impl Panel {
    pub(super) fn paste(&mut self, text: &str) {
        if let Self::Paths(draft) = self {
            draft.append(text);
        }
    }

    pub(super) fn can_confirm(&self) -> bool {
        matches!(self, Self::Confirm(_, review) if review.at_end)
    }

    fn close(self) {
        if let Self::Resolving(_, task) = self {
            task.abort();
        }
    }

    pub(super) fn draw(&mut self, f: &mut Frame, area: Rect, transfer: &Transfer, server: &str) {
        if let Self::Confirm(_, review) = self {
            review.at_end = false;
        }
        if area.w < 14 || area.h < 6 {
            return;
        }
        let w = area.w.min(88);
        let mut cursor_x = None;
        let mut rest = Review::default();
        let scrollable = matches!(self, Self::Confirm(..) | Self::Details(_));
        let details = matches!(self, Self::Details(_));
        let (title, rows, footer, review) = match self {
            Self::Paths(draft) => {
                let note = match (draft.direction, draft.local.is_some()) {
                    (_, false) => LOCAL,
                    (Direction::Upload, true) => {
                        "Absolute path, or relative to the original pane. Blank uses its folder."
                    }
                    (Direction::Download, true) => "Absolute path, or relative to the original pane.",
                };
                let text = tail(&draft.text, usize::from(w - 5));
                cursor_x = Some(2 + text.width() as u16);
                let mut rows = vec![ui::truncate(draft.label(), usize::from(w - 4)), text];
                if let Some(err) = &draft.error {
                    rows.push(err.clone());
                }
                rows.extend([String::new(), note.into()]);
                (draft.direction.title(), rows, "Enter next  ·  Esc cancel", &mut rest)
            }
            Self::Resolving(dir, _) => {
                (dir.title(), vec!["Checking the server and resolving paths…".into()], "Esc cancel", &mut rest)
            }
            Self::Confirm(offer, review) => {
                (offer.direction.confirmation(), offer.describe(server), "y confirm  ·  Esc cancel", review)
            }
            Self::Details(review) => {
                let footer = if transfer.job.as_ref().is_some_and(Job::can_cancel) {
                    "x cancel  ·  Esc return"
                } else {
                    "Esc return"
                };
                ("File transfer", transfer.details(), footer, review)
            }
        };
        let width = usize::from(w - 4);
        let rows: Vec<_> = rows.iter().flat_map(|row| wrap(row, width)).collect();
        let h = (rows.len() + 4).clamp(6, usize::from(area.h.min(15))) as u16;
        let rect = Rect { x: (area.w - w) / 2, y: (area.h - h) / 2, w, h };
        let bg = Color::Rgb { r: 0x26, g: 0x28, b: 0x32 };
        let style = Cell { fg: Color::White, bg, ..Cell::default() };
        let border = Cell { fg: Color::Cyan, ..style.clone() };
        ui::fill(f, rect, bg);
        ui::draw_box(f, rect, title, &border);
        f.cursor = None;

        let capacity = usize::from(h - 4);
        let details_scroll = details && rows.len() > capacity;
        let visible = capacity - usize::from(details_scroll);
        let last = rows.len().saturating_sub(visible);
        review.offset = review.offset.min(last);
        review.at_end = review.offset == last;
        for (i, row) in rows.iter().skip(review.offset).take(visible).enumerate() {
            f.put_clipped(rect.x + 2, rect.y + 2 + i as u16, w - 4, row, &style);
        }
        let controls = Cell { fg: Color::Cyan, ..style };
        if details_scroll {
            let hint = if review.offset == 0 {
                "↓ more"
            } else if review.at_end {
                "↑ previous"
            } else {
                "↑↓ scroll"
            };
            f.put_clipped(rect.x + 2, rect.y + h - 3, w - 4, hint, &controls);
        }
        let footer = if !details && scrollable && !review.at_end {
            format!("↓ more  ·  {}", if footer.contains("cancel") { "Esc cancel" } else { "Esc return" })
        } else if !details && scrollable && last != 0 {
            format!("↑ previous  ·  {footer}")
        } else {
            footer.into()
        };
        f.put_clipped(rect.x + 2, rect.y + h - 2, w - 4, &footer, &controls);
        if let Some(x) = cursor_x {
            f.cursor = Some(CursorState { x: rect.x + x, y: rect.y + 3, style: SetCursorStyle::SteadyBar });
        }
    }
}

fn tail(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.into();
    }
    let mut remaining = width - 1;
    let suffix: Vec<_> = text
        .graphemes(true)
        .rev()
        .take_while(|g| {
            if let Some(next) = remaining.checked_sub(g.width()) {
                remaining = next;
                true
            } else {
                false
            }
        })
        .collect();
    format!("…{}", suffix.into_iter().rev().collect::<String>())
}

fn visible_text(text: &str) -> String {
    let mut safe = String::new();
    for ch in text.chars() {
        if ch.is_control() {
            safe.extend(ch.escape_default());
        } else {
            safe.push(ch);
        }
    }
    safe
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let safe = visible_text(text);
    let mut lines = vec![String::new()];
    let mut used = 0;
    for word in safe.split_inclusive(' ') {
        if used != 0 && used + word.trim_end_matches(' ').width() > width {
            lines.push(String::new());
            used = 0;
        }
        // A path can be longer than the whole row without any spaces.
        for g in word.graphemes(true) {
            let cells = g.width();
            if used + cells > width {
                if g == " " {
                    continue;
                }
                lines.push(String::new());
                used = 0;
            }
            lines.last_mut().unwrap().push_str(g);
            used += cells;
        }
    }
    lines
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    Cancel,
    Disconnect,
    Exit,
}

enum Outcome {
    Done(String),
    Cancelled,
    Disconnected,
    Failed(String),
    Partial(String),
    Unknown,
    BlockUnconfirmed,
}

pub(super) struct Report {
    direction: Direction,
    outcome: Outcome,
    destination: String,
}

impl Report {
    fn summary(&self) -> String {
        let status = match self.outcome {
            Outcome::Done(_) => "complete",
            Outcome::Cancelled => "cancelled",
            Outcome::Disconnected => "stopped: disconnected",
            Outcome::Failed(_) => "failed",
            Outcome::Partial(_) => "failed while finishing",
            Outcome::Unknown => "outcome unknown",
            Outcome::BlockUnconfirmed => "block unconfirmed",
        };
        format!("{} {status}", self.direction.title())
    }

    fn detail(&self) -> String {
        let detail = match &self.outcome {
            Outcome::Done(detail) | Outcome::Failed(detail) => detail.clone(),
            Outcome::Partial(detail) => {
                format!("{detail}. Check {} for partial changes before trying again.", self.destination)
            }
            Outcome::Unknown => {
                format!("Rex may have written to {}. Check the server before trying again.", self.destination)
            }
            Outcome::BlockUnconfirmed => {
                "Rex did not confirm the transfer block. An unused block may remain on the server.".into()
            }
            Outcome::Cancelled => "Stopped before the final write.".into(),
            Outcome::Disconnected => "The Rex connection dropped before the final write.".into(),
        };
        visible_text(&detail)
    }

    pub(super) fn text(&self) -> String {
        format!("{}. {}", self.summary(), self.detail())
    }
}

struct Job {
    direction: Direction,
    destination: String,
    commit: Arc<TransferCommit>,
    progress: watch::Receiver<Progress>,
    last: Progress,
    stop: Option<oneshot::Sender<Stop>>,
    task: JoinHandle<Report>,
}

impl Job {
    fn can_cancel(&self) -> bool {
        self.stop.is_some() && !self.commit.started()
    }

    fn request_stop(&mut self, stop: Stop) {
        if let Some(sender) = self.stop.take() {
            let _ = sender.send(stop);
        }
    }

    fn summary(&self) -> String {
        let title = self.direction.title();
        match self.last.phase {
            Phase::Finishing => format!("{title} finishing"),
            _ if self.stop.is_none() => format!("{title} stopping"),
            Phase::Preparing => format!("{title} preparing"),
            Phase::Copying => format!("{title} copying {}/{} bytes", self.last.done, self.last.total),
        }
    }

    async fn result(self) -> Report {
        self.task.await.unwrap_or_else(|e| Report {
            direction: self.direction,
            outcome: if self.direction == Direction::Upload && self.commit.started() {
                Outcome::Unknown
            } else {
                Outcome::Failed(e.to_string())
            },
            destination: self.destination,
        })
    }
}

#[derive(Default)]
pub(super) struct Transfer {
    job: Option<Job>,
    report: Option<Report>,
    pub(super) cleanups: Vec<BlockCleanup>,
}

impl Transfer {
    pub(super) fn running(&self) -> bool {
        self.job.is_some()
    }

    pub(super) fn summary(&self) -> Option<String> {
        self.job.as_ref().map(Job::summary).or_else(|| self.report.as_ref().map(Report::summary))
    }

    fn details(&self) -> Vec<String> {
        if let Some(job) = &self.job {
            let hint = if job.last.phase == Phase::Finishing {
                "The final write is in progress."
            } else {
                "Return to the terminal while this transfer runs."
            };
            vec![job.summary(), format!("To {}", job.destination), hint.into()]
        } else if let Some(report) = &self.report {
            vec![report.summary(), report.detail()]
        } else {
            vec!["No file transfer has run.".into()]
        }
    }

    pub(super) async fn shutdown(&mut self) -> Option<Report> {
        let report = if let Some(mut job) = self.job.take() {
            job.request_stop(Stop::Exit);
            Some(self.finish(job).await)
        } else {
            None
        };
        BlockCleanup::drain(std::mem::take(&mut self.cleanups)).await;
        report
    }

    async fn finish(&mut self, job: Job) -> Report {
        let commit = job.commit.clone();
        let report = job.result().await;
        self.cleanups.retain(|cleanup| !cleanup.is_finished());
        self.cleanups.extend(commit.block_cleanup());
        report
    }
}

impl App {
    pub(super) fn open_transfer(&mut self, direction: Direction, received: Option<u64>) {
        if self.transfer.running() {
            self.transfer_details();
            return;
        }
        let Some(connection) = received.filter(|&conn| self.display.displayed() == Some(conn) && self.accepts(conn))
        else {
            self.connection_changed();
            return;
        };
        if self.attach_attempts.switch_pending() {
            self.status = Some("Wait for the session switch before starting a transfer.".into());
            return;
        }
        if self.attachment.control().connection_info().is_some_and(|info| info.revision < MIN_REVISION) {
            self.status = Some(format!("File transfers need Rex API r{MIN_REVISION} or newer."));
            return;
        }
        let pane = self.focused_block().filter(|block| self.is_terminal(block));
        if direction == Direction::Upload && pane.is_none() {
            self.status = Some("Focus a terminal pane to upload.".into());
            return;
        }
        let binding = Binding { connection, session: self.attachment.session().to_owned(), pane };
        let draft = Draft { direction, binding, local: None, text: String::new(), error: None };
        self.show_overlay(Overlay::Transfer(Panel::Paths(draft)));
    }

    pub(super) fn transfer_details(&mut self) {
        self.show_overlay(Overlay::Transfer(Panel::Details(Review::default())));
    }

    fn binding_current(&self, binding: &Binding) -> bool {
        self.accepts(binding.connection)
            && self.attachment.session() == binding.session
            && !self.attach_attempts.switch_pending()
            && binding.pane.as_ref().is_none_or(|pane| self.is_terminal(pane))
    }

    pub(super) fn transfer_key(&mut self, panel: Panel, key: KeyEvent, committed: Option<&str>, received: Option<u64>) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Esc || (ctrl && key.code == KeyCode::Char('c')) {
            panel.close();
            return;
        }
        let panel = match panel {
            Panel::Paths(mut draft) => {
                match key.code {
                    KeyCode::Enter if key.kind == KeyEventKind::Press => {
                        if !self.binding_current(&draft.binding) {
                            self.status = Some("Transfer target changed. Open the transfer again.".into());
                            return;
                        }
                        if draft.error.is_none() {
                            if draft.local.is_none() {
                                match local_path(draft.direction, &draft.text) {
                                    Ok(path) => {
                                        draft.local = Some(path);
                                        draft.text.clear();
                                    }
                                    Err(err) => draft.error = Some(err.to_string()),
                                }
                            } else {
                                if draft.text.is_empty() && draft.direction == Direction::Upload {
                                    draft.text.push('.');
                                }
                                match validate_path(&draft.text) {
                                    Ok(()) => {
                                        let direction = draft.direction;
                                        let task = tokio::spawn(resolve(self.attachment.control().clone(), draft));
                                        self.overlay = Some(Overlay::Transfer(Panel::Resolving(direction, task)));
                                        return;
                                    }
                                    Err(err) => draft.error = Some(err.to_string()),
                                }
                            }
                        }
                    }
                    KeyCode::Backspace => {
                        text_edit::backspace(&mut draft.text);
                        draft.error = None;
                    }
                    KeyCode::Char('u') if ctrl => {
                        draft.text.clear();
                        draft.error = None;
                    }
                    KeyCode::Char(ch)
                        if !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) =>
                    {
                        let mut fallback = [0; 4];
                        let typed = text_edit::key_text(ch, committed, &mut fallback);
                        if !typed.is_empty() {
                            draft.append(&typed);
                        }
                    }
                    _ => {}
                }
                Panel::Paths(draft)
            }
            Panel::Confirm(offer, mut review) => {
                if key.code == KeyCode::Char('y')
                    && key.modifiers.is_empty()
                    && key.kind == KeyEventKind::Press
                    && review.at_end
                    && received == Some(offer.binding.connection)
                    && self.display.target() == InputTarget::Pane(received)
                {
                    if self.binding_current(&offer.binding) {
                        self.transfer.job = Some(start_job(
                            self.attachment.control().clone(),
                            self.attachment.endpoint().to_owned(),
                            offer,
                        ));
                        self.transfer.report = None;
                    } else {
                        self.status = Some("Transfer target changed. Open the transfer again.".into());
                    }
                    return;
                }
                review.scroll(key.code);
                Panel::Confirm(offer, review)
            }
            Panel::Details(mut review) => {
                if key.code == KeyCode::Char('x')
                    && key.modifiers.is_empty()
                    && let Some(job) = &mut self.transfer.job
                    && job.commit.cancel_before_commit()
                {
                    job.request_stop(Stop::Cancel);
                }
                review.scroll(key.code);
                Panel::Details(review)
            }
            panel @ Panel::Resolving(..) => panel,
        };
        self.overlay = Some(Overlay::Transfer(panel));
    }

    pub(super) async fn poll_transfer(&mut self) {
        if matches!(&self.overlay, Some(Overlay::Transfer(Panel::Resolving(_, task))) if task.is_finished())
            && let Some(Overlay::Transfer(Panel::Resolving(direction, task))) = self.overlay.take()
        {
            match task.await {
                Ok(Ok(offer)) if self.binding_current(&offer.binding) => {
                    self.show_overlay(Overlay::Transfer(Panel::Confirm(offer, Review::default())));
                    self.display.clear_pane_target();
                }
                result => {
                    let detail = match result {
                        Ok(Ok(_)) => CONNECTION_CHANGED.into(),
                        Ok(Err(error)) => format!("{error:#}"),
                        Err(error) => error.to_string(),
                    };
                    self.transfer.report =
                        Some(Report { direction, outcome: Outcome::Failed(detail), destination: String::new() });
                    self.transfer_details();
                }
            }
            self.dirty = true;
        }
        if let Some(job) = &mut self.transfer.job {
            let progress = *job.progress.borrow_and_update();
            if job.last != progress {
                job.last = progress;
                self.dirty = true;
            }
        }
        if self.transfer.job.as_ref().is_some_and(|job| job.task.is_finished()) {
            let job = self.transfer.job.take().expect("the transfer has finished");
            self.transfer.report = Some(self.transfer.finish(job).await);
            self.dirty = true;
        }
    }

    pub(super) fn transfer_lost(&mut self) {
        if matches!(&self.overlay, Some(Overlay::Transfer(panel)) if !matches!(panel, Panel::Details(_)))
            && let Some(Overlay::Transfer(panel)) = self.overlay.take()
        {
            panel.close();
            self.connection_changed();
        }
        if let Some(job) = &mut self.transfer.job {
            job.request_stop(Stop::Disconnect);
        }
    }
}

fn start_job(ctl: Control, server: String, offer: Offer) -> Job {
    let direction = offer.direction;
    let destination = match direction {
        Direction::Upload => offer.remote_path(),
        Direction::Download => offer.local.display().to_string(),
    };
    let worker_destination = destination.clone();
    let start = Progress { phase: Phase::Preparing, done: 0, total: 0 };
    let (progress_tx, progress) = watch::channel(start);
    let (stop, stopped) = oneshot::channel();
    let commit = Arc::new(TransferCommit::tracking_download_writes());
    let worker_commit = commit.clone();
    let task = tokio::spawn(async move {
        let work = copy(&ctl, &server, &offer, worker_commit.clone(), move |p| {
            progress_tx.send_replace(p);
        });
        let outcome = settle(work, stopped, direction, &worker_commit).await;
        worker_commit.wait_for_download_writes().await;
        Report { direction, outcome, destination: worker_destination }
    });
    Job { direction, destination, commit, progress, last: start, stop: Some(stop), task }
}

async fn settle(
    work: impl Future<Output = Result<String>>,
    mut stopped: oneshot::Receiver<Stop>,
    direction: Direction,
    commit: &TransferCommit,
) -> Outcome {
    tokio::pin!(work);
    let (result, stop) = tokio::select! {
        biased;
        result = &mut work => (Some(result), stopped.try_recv().ok()),
        Ok(stop) = &mut stopped => {
            if commit.cancel_before_commit() {
                // If Rex has the create, keep its reply so core can close the block.
                let result = if commit.awaiting_block_result() { Some(work.await) } else { None };
                (result, Some(stop))
            } else if direction == Direction::Download || stop == Stop::Cancel {
                (Some(work.await), None)
            } else {
                return Outcome::Unknown;
            }
        }
    };
    classify(result, stop, direction, commit.started())
}

fn classify(result: Option<Result<String>>, stop: Option<Stop>, direction: Direction, committed: bool) -> Outcome {
    match result {
        Some(Ok(detail)) => Outcome::Done(detail),
        Some(Err(err)) if fs_transfer::is_outcome_unknown(&err) => Outcome::Unknown,
        Some(Err(err)) if unconfirmed_create_method(&err) == Some(NewBlock::METHOD) => Outcome::BlockUnconfirmed,
        Some(Err(err)) if committed && direction == Direction::Upload => Outcome::Partial(format!("{err:#}")),
        _ if stop == Some(Stop::Disconnect) => Outcome::Disconnected,
        _ if stop.is_some() => Outcome::Cancelled,
        Some(Err(err)) => Outcome::Failed(format!("{err:#}")),
        None => unreachable!("a transfer with no result was stopped"),
    }
}

async fn copy(
    ctl: &Control,
    server: &str,
    offer: &Offer,
    commit: Arc<TransferCommit>,
    report: impl FnMut(Progress) + Send,
) -> Result<String> {
    let binding = &offer.binding;
    let target = Target {
        ctl,
        connection: binding.connection,
        server,
        session: &binding.session,
        working_dir: &offer.remote_dir,
    };
    match offer.direction {
        Direction::Upload => {
            let paths = [offer.local.clone()];
            let plan = tokio::task::spawn_blocking(move || UploadPlan::new(&paths, LIMITS)).await??;
            let pane = binding.pane.as_deref().context("The upload needs a terminal pane to check the destination.")?;
            let list = ctl
                .call_on_connection(
                    binding.connection,
                    "com.superlogical.terminal.list_dir",
                    json!({
                        "session_id": binding.session, "block_id": pane,
                        "args": {"path": offer.remote_dir, "files": true, "prefix": offer.name, "limit": 2000}
                    }),
                )
                .await
                .context("Could not check the upload destination")?;
            check_conflict(&list, &offer.name)?;
            let result = fs_transfer::upload_with_commit(target, &plan, None, &commit, report).await?;
            let dir = if result.path.is_empty() { &offer.remote_dir } else { &result.path };
            Ok(format!("Saved to {}.{}", joined(dir, &offer.name), skipped(plan.skipped, "links or special entries")))
        }
        Direction::Download => {
            let paths = [fs_transfer::literal_download_arg(&offer.remote_path())];
            let result =
                fs_transfer::download_with_commit(target, &paths, &offer.local, "Rex download", commit, report).await?;
            Ok(format!("Saved to {}.{}", result.path.display(), skipped(result.skipped_links, "links")))
        }
    }
}

fn skipped(count: u64, what: &str) -> String {
    if count == 0 { String::new() } else { format!(" Skipped {count} {what}.") }
}

fn check_conflict(list: &Value, name: &str) -> Result<()> {
    ensure!(list["status"] == "ok", "Cannot read the server destination ({})", list["status"]);
    let entries = match list.get("entries") {
        Some(Value::Array(entries)) => entries.as_slice(),
        Some(Value::Null) => &[],
        _ => bail!("Rex did not return a directory listing."),
    };
    let folded = name.to_lowercase();
    for entry in entries {
        let entry = entry["name"].as_str().ok_or_else(|| anyhow!("Rex returned an unnamed directory entry."))?;
        ensure!(
            entry.to_lowercase() != folded,
            "A server entry named {entry:?} already exists. Choose another folder."
        );
    }
    ensure!(list["truncated"] == false, "The destination check was incomplete. Choose another folder.");
    Ok(())
}

#[cfg(test)]
mod tests;
