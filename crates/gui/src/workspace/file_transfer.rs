//! Upload to Pane Folder and Download from Pane: copying files between this
//! machine and a pane's directory on its server, through
//! [`rex_core::fs_transfer`].
//!
//! A job is bound, when its action starts, to the control connection, the
//! session, the pane and the host the window shows. Every later step (a
//! chooser closing, the confirmation, the start) holds that binding against
//! what the window shows then, and sends nothing once it no longer matches.
//! Only choices made in the window move a job forward: both actions are
//! local-only, so neither another client nor a script can start one, pick a
//! local file or answer the confirmation, whatever Remote Control is set to.

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use rex_core::{
    control::Control,
    fs_transfer::{self, BlockCleanup, LIMITS, Phase, Progress, TransferCommit, Unsupported, UploadPlan},
    server, session, terminal_drop,
};
use serde_json::json;
use tokio::sync::watch;

use super::{
    Opening, Workspace,
    create_notice::block_create_unconfirmed,
    file_drag::{ExportDownload, Prepared, Ready},
};
use crate::{
    dirs::{self, Purpose},
    links::Location,
    palette::Mode,
};

mod card;
mod chooser;
mod drops;
mod eligibility;
mod exit;
mod folder_reveal;
mod offers;
mod runner;

use card::{DownloadAction, FADE};
use drops::DropEnd;
pub(crate) use eligibility::Unavailable;
use eligibility::{CreatorState, folder_drop_availability};
#[allow(unused_imports, reason = "preserve the file_transfer capability API")]
pub(crate) use eligibility::{Facts, availability};
pub(crate) use offers::{Choice, HostChange, Page};
use offers::{counted, local_label, size_label};
use runner::TransferTask;

/// How long a finished job's card stays unless it reports a failure, which
/// stays until it is closed.
const ENDED: Duration = Duration::from_secs(8);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Upload,
    Download,
    /// Files and folders dropped on a shell or file browser.
    Drop,
}

impl Direction {
    fn failure_message(self) -> &'static str {
        match self {
            Self::Upload => "Upload failed",
            Self::Download => "Download failed",
            Self::Drop => "Drop failed",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Upload => "upload",
            Self::Download => "download",
            Self::Drop => "drop",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Upload => "Upload",
            Self::Download => "Download",
            Self::Drop => "Drop",
        }
    }
}

/// Where a job runs, fixed when its action starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    pub(crate) connection: u64,
    client: String,
    server: String,
    pub(crate) session: String,
    pub(crate) block: String,
    /// What the window calls the server, which the confirmation and the
    /// card name.
    pub(crate) host: String,
    /// The server account's home directory, to write its paths with `~`.
    home: String,
}

/// What the window shows, to hold a [`Binding`] against.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shown<'a> {
    /// The live control connection, if there is one.
    pub connection: Option<u64>,
    pub client: &'a str,
    pub server: &'a str,
    pub session: &'a str,
    pub switching: bool,
    /// Whether the bound pane is still a terminal of the shown session.
    pub pane: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stale {
    Connection,
    Session,
    Pane,
}

impl Stale {
    fn message(self, host: &str) -> String {
        match self {
            Self::Connection => format!("The connection to {host} changed. Nothing was sent."),
            Self::Session => "The window shows another session now. Nothing was sent.".to_owned(),
            Self::Pane => "The pane closed. Nothing was sent.".to_owned(),
        }
    }
}

impl Binding {
    /// Why the binding no longer matches what the window shows. Which pane
    /// has focus isn't asked: the job belongs to the pane it started from.
    pub(crate) fn stale(&self, now: Shown) -> Option<Stale> {
        if now.connection != Some(self.connection) || now.client != self.client || now.server != self.server {
            return Some(Stale::Connection);
        }
        if now.switching || now.session != self.session {
            return Some(Stale::Session);
        }
        (!now.pane).then_some(Stale::Pane)
    }

    fn place(&self, dir: &str) -> String {
        format!("{} on {}", dirs::abbreviate(dir, &self.home), self.host)
    }
}

/// What a confirmation asks about and, once confirmed, what runs.
#[derive(Clone, Debug)]
pub(crate) struct Offer {
    id: u64,
    binding: Binding,
    /// The server directory the job's paths are relative to.
    dir: String,
    what: What,
}

#[derive(Clone, Debug)]
enum What {
    Export(ExportDownload),
    Upload {
        plan: Arc<UploadPlan>,
        names: Vec<String>,
    },
    Download {
        names: Vec<String>,
        /// The local folder the download is saved in.
        to: PathBuf,
    },
}

impl What {
    fn upload(paths: &[PathBuf]) -> anyhow::Result<Self> {
        let plan = Arc::new(UploadPlan::new(paths, LIMITS)?);
        let names =
            paths.iter().map(|p| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()).collect();
        Ok(Self::Upload { plan, names })
    }
}

/// Why a transfer failed, in a sentence. A limit is given in the units the
/// rest of the card uses rather than as a count of bytes.
fn reason(e: &anyhow::Error) -> String {
    match e.downcast_ref::<fs_transfer::OverLimit>() {
        Some(over) if over.what.contains("bytes") => {
            let archive = if over.what.starts_with("archive") { " of archive" } else { "" };
            format!("One transfer carries at most {}{archive}.", size_label(over.limit))
        }
        Some(over) => format!("One transfer carries at most {} {}.", over.limit, over.what),
        None => {
            // A wrapped error often repeats its cause word for word.
            let mut text = String::new();
            let refusal = rex_core::control::creation_refusal(e);
            for cause in e.chain() {
                let cause = match refusal {
                    Some((code, message)) if cause.source().is_none() => format!("{code}: {message}"),
                    _ => cause.to_string(),
                };
                if text.is_empty() {
                    text = cause;
                } else if !text.contains(&cause) {
                    text = format!("{text}: {cause}");
                }
            }
            sentence(text)
        }
    }
}

fn sentence(mut text: String) -> String {
    if let Some(first) = text.get(..1).map(str::to_uppercase) {
        text.replace_range(..1, &first);
    }
    if !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    text
}

/// How a job ended.
#[derive(Clone, PartialEq, Eq)]
enum Outcome {
    Export(Result<Arc<Prepared>, String>),
    /// The upload's destination on the server.
    Uploaded(String),
    Downloaded {
        path: PathBuf,
        skipped_links: u64,
    },
    Failed(String),
    BlockUnconfirmed,
    UploadWriteFailed(String),
    /// The upload began committing without a definitive result.
    Unknown,
    Cancelled,
    /// The job's control connection stopped being the window's.
    Disconnected,
    Drop(DropEnd),
}

impl fmt::Debug for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Paths and server refusal text are for the card, not diagnostics.
        match self {
            Self::Export(_) => f.write_str("Export"),
            Self::Uploaded(_) => f.debug_tuple("Uploaded").finish_non_exhaustive(),
            Self::Downloaded { skipped_links, .. } => {
                f.debug_struct("Downloaded").field("skipped_links", skipped_links).finish_non_exhaustive()
            }
            Self::Failed(_) => f.debug_tuple("Failed").finish_non_exhaustive(),
            Self::BlockUnconfirmed => f.write_str("BlockUnconfirmed"),
            Self::UploadWriteFailed(_) => f.write_str("UploadWriteFailed"),
            Self::Unknown => f.write_str("Unknown"),
            Self::Cancelled => f.write_str("Cancelled"),
            Self::Disconnected => f.write_str("Disconnected"),
            Self::Drop(end) => end.fmt(f),
        }
    }
}

impl Outcome {
    fn accessible_message(&self, direction: Direction) -> &'static str {
        match self {
            Self::Export(Ok(_)) => "Temporary copy ready. Drag the same item again within two minutes.",
            Self::Export(Err(_)) => "Download failed",
            Self::Uploaded(_) => "Upload complete",
            Self::Downloaded { skipped_links: 0, .. } => "Download complete",
            Self::Downloaded { .. } => "Download complete. Some links were skipped.",
            Self::Failed(_) | Self::BlockUnconfirmed => direction.failure_message(),
            Self::UploadWriteFailed(_) => "Upload failed. Some files may have changed.",
            Self::Unknown => match direction {
                Direction::Drop => "Drop outcome unknown",
                _ => "Upload outcome unknown",
            },
            Self::Cancelled => match direction {
                Direction::Upload => "Upload cancelled",
                Direction::Download => "Download cancelled",
                Direction::Drop => "Drop cancelled",
            },
            Self::Disconnected => match direction {
                Direction::Upload => "Upload stopped. Connection changed.",
                Direction::Download => "Download stopped. Connection changed.",
                Direction::Drop => "Drop stopped. Connection changed.",
            },
            Self::Drop(end) => end.accessible_message(),
        }
    }

    fn of_error(e: &anyhow::Error) -> Self {
        if block_create_unconfirmed(e) {
            Self::BlockUnconfirmed
        } else if fs_transfer::is_outcome_unknown(e) {
            Self::Unknown
        } else if e.chain().any(|cause| cause.is::<fs_transfer::UploadWriteFailed>()) {
            Self::UploadWriteFailed(reason(e))
        } else {
            Self::Failed(reason(e))
        }
    }

    fn stopped(commit_started: bool, disconnected: bool) -> Self {
        match (commit_started, disconnected) {
            (true, _) => Self::Unknown,
            (false, true) => Self::Disconnected,
            (false, false) => Self::Cancelled,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Done,
    Plain,
    Failed,
}

#[derive(Clone, PartialEq, Eq)]
struct Ended {
    accessible_message: &'static str,
    text: String,
    detail: Option<String>,
    skipped_note: Option<String>,
    local_download: Option<PathBuf>,
    tone: Tone,
}

impl fmt::Debug for Ended {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ended").field("tone", &self.tone).finish_non_exhaustive()
    }
}

/// What a job's card says while it runs and once it has ended.
#[derive(Clone, Debug)]
struct Label {
    direction: Direction,
    /// One root's name, or how many there are.
    what: String,
    paths_to_type: usize,
    host: String,
    /// The server directory as shown, home abbreviated.
    dir: String,
    home: String,
}

impl Label {
    fn running(&self) -> String {
        match self.direction {
            Direction::Upload => format!("Uploading {} to {}", self.what, self.host),
            Direction::Download => format!("Downloading {} from {}", self.what, self.host),
            Direction::Drop => format!("Copying {} to {}", self.what, self.host),
        }
    }

    fn progress(&self, p: Progress) -> String {
        if self.direction == Direction::Drop && p.phase == Phase::Preparing && p.done > 0 {
            return format!("Read {} from the file browser", size_label(p.done));
        }
        if self.direction != Direction::Drop || self.paths_to_type == 0 || p.phase != Phase::Copying {
            return card::phase_label(self.direction, p);
        }
        let typed =
            if self.paths_to_type == 1 { "The path is typed at the end." } else { "The paths are typed at the end." };
        format!("{} of {}. {typed}", size_label(p.done), size_label(p.total))
    }

    fn ended(&self, outcome: Outcome) -> Ended {
        let title = self.direction.title();
        let accessible_message = outcome.accessible_message(self.direction);
        let mut skipped_note = None;
        let mut local_download = None;
        let (text, detail, tone) = match outcome {
            outcome if self.direction == Direction::Drop => drops::ended(self, outcome),
            Outcome::Drop(_) => unreachable!("only a drop ends as one"),
            Outcome::Export(Ok(_)) => (
                format!("Ready to drag {}", self.what),
                Some("Drag the same item out again within two minutes.".into()),
                Tone::Done,
            ),
            Outcome::Uploaded(path) => {
                let at = if path.is_empty() { self.dir.clone() } else { dirs::abbreviate(&path, &self.home) };
                (format!("Uploaded {} to {}", self.what, self.host), Some(at), Tone::Done)
            }
            Outcome::Downloaded { path, skipped_links } => {
                let mut at = local_label(&path);
                local_download = Some(path);
                skipped_note = match skipped_links {
                    0 => None,
                    1 => Some("1 link was left out.".to_owned()),
                    n => Some(format!("{n} links were left out.")),
                };
                if skipped_note.is_some() {
                    at.push('.');
                }
                (format!("Downloaded {} from {}", self.what, self.host), Some(at), Tone::Done)
            }
            Outcome::Failed(why) | Outcome::Export(Err(why)) => (format!("{title} failed"), Some(why), Tone::Failed),
            Outcome::BlockUnconfirmed => (
                format!("{title} failed"),
                Some("Rex didn't confirm the transfer, so nothing was transferred. You can try again.".to_owned()),
                Tone::Failed,
            ),
            Outcome::UploadWriteFailed(why) => (
                "Upload failed while finishing".to_owned(),
                Some(format!(
                    "Some files may have changed. Check {} on {} before trying again. {why}",
                    self.dir, self.host
                )),
                Tone::Failed,
            ),
            Outcome::Unknown => (
                "Upload sent, but its outcome is unknown".to_owned(),
                Some(format!(
                    "Rex didn't confirm it and it wasn't sent again. Check {} on {} first.",
                    self.dir, self.host
                )),
                Tone::Failed,
            ),
            Outcome::Cancelled => (format!("{title} cancelled"), None, Tone::Plain),
            Outcome::Disconnected => {
                (format!("{title} stopped"), Some(format!("The connection to {} changed.", self.host)), Tone::Failed)
            }
        };
        Ended { accessible_message, text, detail, skipped_note, local_download, tone }
    }
}

enum State {
    Running {
        progress: watch::Receiver<Progress>,
        seen: Progress,
        commit: Arc<TransferCommit>,
        settling: bool,
        stopping: Option<Outcome>,
        task: TransferTask,
    },
    Ended {
        ended: Ended,
        at: Instant,
        /// Stopped from the window, so a result that had already arrived
        /// when it was stopped still replaces this.
        stopped: bool,
    },
}

struct Job {
    id: u64,
    connection: u64,
    label: Label,
    state: State,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StopReason {
    Cancel,
    Leave,
    Disconnect,
}

impl Job {
    fn stop_outcome(&mut self, reason: StopReason) -> Option<Outcome> {
        let State::Running { commit, progress, seen, settling, stopping, .. } = &mut self.state else { return None };
        if stopping.is_some() {
            return None;
        }
        let disconnected = reason == StopReason::Disconnect;
        let committed = !commit.cancel_before_commit();
        if committed && reason == StopReason::Cancel && self.label.direction != Direction::Download {
            // A click from before the end marker must leave the receipt reader alive.
            return None;
        }
        if commit.awaiting_block_result() {
            // Aborting now would discard whether Rex confirmed the detached block.
            *stopping = Some(Outcome::stopped(false, disconnected));
            return None;
        }
        if committed && (disconnected || self.label.direction == Direction::Download) {
            // An upload's or a drop's result arrives on its data stream independently of
            // control. A download's local publication also owns its result.
            *seen = *progress.borrow();
            *settling = true;
            return None;
        }
        Some(Outcome::stopped(committed, disconnected))
    }

    fn download_actions(&self, now: Instant, can_reveal: bool) -> &'static [DownloadAction] {
        match (self.local_download(now).is_some(), can_reveal) {
            (true, true) => &[DownloadAction::Reveal, DownloadAction::Copy],
            (true, false) => &[DownloadAction::Copy],
            (false, _) => &[],
        }
    }

    fn local_download(&self, now: Instant) -> Option<&Path> {
        match &self.state {
            State::Ended { ended, at, .. } if now.duration_since(*at) < ENDED => ended.local_download.as_deref(),
            _ => None,
        }
    }

    fn settling(&self) -> bool {
        self.label.direction == Direction::Download
            && matches!(&self.state, State::Running { commit, .. } if commit.started())
    }

    /// Whether everything an upload or a drop sends has gone, so only the server can end it.
    fn finishing_upload(&self) -> bool {
        self.label.direction != Direction::Download
            && matches!(&self.state, State::Running { commit, .. } if commit.started())
    }

    fn end(&mut self, outcome: Outcome, stopped: bool, at: Instant) -> bool {
        let ended = self.label.ended(outcome);
        let fades = ended.tone != Tone::Failed;
        self.state = State::Ended { ended, at, stopped };
        fades
    }
}

/// A transfer choosing a server directory, with its local selection if it
/// started from a drop rather than the palette or pane menu.
#[derive(Clone)]
pub(crate) struct BrowseTransfer {
    pub(crate) binding: Binding,
    pub(crate) location: Option<Location>,
    dropped: Option<Arc<[PathBuf]>>,
}

/// A step that is out of the window's hands until it answers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wait {
    /// Asking the server, or reading what was chosen.
    Work,
    Chooser,
}

#[derive(Default)]
pub(crate) struct Transfers {
    pub(super) ready_export: Option<Ready>,
    seq: u64,
    waiting: Option<(u64, Wait)>,
    /// The pane a transfer's directory browser is about to open on.
    browse: Option<BrowseTransfer>,
    /// What a connection's server said about the fs block, once asked.
    creator: Option<(u64, CreatorState)>,
    probing: Option<u64>,
    job: Option<Job>,
    pub(super) inspecting_copy: std::rc::Weak<super::file_drag::CopyGuard>,
    /// A failure that a drop's job took the place of. It shows again when that job leaves no card.
    earlier: Option<Job>,
    /// A drop too recent to show a card: most end before one could be read.
    quiet: Option<u64>,
    cleanups: Vec<BlockCleanup>,
}

impl Transfers {
    pub(super) fn dismiss_ended(&mut self) -> bool {
        if self.running_quietly() {
            return self.earlier.take().is_some();
        }
        let ended = self.job.as_ref().is_some_and(|job| matches!(job.state, State::Ended { .. }));
        if ended {
            self.clear_job();
        }
        ended
    }

    fn is_running(&self, id: u64) -> bool {
        self.job.as_ref().is_some_and(|job| job.id == id && matches!(job.state, State::Running { .. }))
    }

    fn running_quietly(&self) -> bool {
        self.quiet.is_some_and(|id| self.is_running(id))
    }

    /// The job whose card is on screen.
    fn shown(&self) -> Option<&Job> {
        if self.running_quietly() { self.earlier.as_ref() } else { self.job.as_ref() }
    }

    fn clear_job(&mut self) {
        self.job = self.earlier.take();
    }

    fn next(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn wait(&mut self, wait: Wait) -> u64 {
        let id = self.next();
        self.waiting = Some((id, wait));
        id
    }

    /// Ends the wait `id` began. False when it is no longer the one waited
    /// on, and its answer is dropped.
    fn waited(&mut self, id: u64) -> bool {
        let ours = self.waiting.is_some_and(|(waiting, _)| waiting == id);
        if ours {
            self.waiting = None;
        }
        ours
    }

    pub(super) fn choosing(&self) -> bool {
        matches!(self.waiting, Some((_, Wait::Chooser)))
    }

    pub(crate) fn abandon_chooser(&mut self, flow: u64) {
        if self.waiting == Some((flow, Wait::Chooser)) {
            self.waiting = None;
        }
    }

    fn running(&self) -> Option<Direction> {
        self.job.as_ref().filter(|j| matches!(j.state, State::Running { .. })).map(|j| j.label.direction)
    }

    fn running_page(&self) -> Option<Page> {
        let direction = self.running()?;
        let job = self.job.as_ref()?;
        Some(Page::Running { id: job.id, direction, finishing: job.finishing_upload() })
    }

    fn download_path(&self, id: u64, now: Instant) -> Option<&Path> {
        self.job.as_ref().filter(|j| j.id == id).and_then(|j| j.local_download(now))
    }

    fn download_path_text(&self, id: u64, now: Instant) -> Option<String> {
        // Clipboard text must be Unicode; only the reveal can keep raw path bytes.
        self.download_path(id, now).map(|path| path.to_string_lossy().into_owned())
    }

    pub(super) fn needs_host_change_confirmation(&self) -> bool {
        self.running().is_some() && !self.job.as_ref().is_some_and(Job::settling)
    }

    fn host_change_page(&self, change: HostChange) -> Option<Page> {
        if !self.needs_host_change_confirmation() {
            return None;
        }
        self.running().map(|direction| Page::Leave { direction, change })
    }

    /// The new root can still report the old job's result (or replace a
    /// provisional stop with a definitive result that was already arriving).
    fn take_switch_notice(&mut self) -> Self {
        let (job, earlier) = (self.job.take(), self.earlier.take());
        Self { job, earlier, seq: self.seq, cleanups: std::mem::take(&mut self.cleanups), ..Self::default() }
    }

    /// The pane the browser that is opening belongs to.
    pub(crate) fn take_browse(&mut self) -> Option<BrowseTransfer> {
        self.browse.take()
    }
}

impl Workspace {
    fn transfer_host(&self) -> String {
        let fallback =
            if server::same_server(self.endpoint(), &self.local_server) { "This Computer" } else { "Current Server" };
        self.settings.host_name(self.endpoint()).unwrap_or_else(|| fallback.to_owned())
    }

    /// The control connection a binding's job runs on, while the window
    /// still shows what the binding was made for.
    fn transfer_control(&self, binding: &Binding) -> Result<Control, Stale> {
        let ctl = self.installed_control();
        let stale = binding.stale(Shown {
            connection: Some(self.accepted_epoch()).filter(|c| self.current_control(*c)),
            client: ctl.map_or("", |c| c.client_id.as_str()),
            server: self.endpoint(),
            session: self.shown_id(),
            switching: self.is_switching() || self.switches.host.is_some(),
            pane: self.terminal_presence(self.shown_id(), &binding.block) == Some(true),
        });
        match (stale, ctl) {
            (None, Some(ctl)) => Ok(ctl.clone()),
            (Some(stale), _) => Err(stale),
            (None, None) => Err(Stale::Connection),
        }
    }

    /// The binding's connection, or a toast saying why nothing was sent.
    pub(crate) fn current_transfer_control(&mut self, binding: &Binding, cx: &mut Context<Self>) -> Option<Control> {
        match self.transfer_control(binding) {
            Ok(ctl) => Some(ctl),
            Err(stale) => {
                self.toast(stale.message(&binding.host), true);
                cx.notify();
                None
            }
        }
    }

    /// Upload to Pane Folder or Download from Pane, on the pane the command
    /// was aimed at. Nothing is offered until the server has said, on this
    /// connection, that it can do it.
    pub(crate) fn start_transfer(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_transfer(direction, self.target_block(), None, None, window, cx);
    }

    pub(super) fn reveal_source(
        &mut self,
        block: String,
        location: Location,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_transfer(Direction::Download, Some(block), None, Some(location), window, cx);
    }

    pub(super) fn drop_to_pane_folder(
        &mut self,
        block: String,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let terminal = self.has_terminal(self.shown_id(), &block);
        if let Err(why) = folder_drop_availability(self.transfer_facts(terminal)) {
            self.toast(why.message(), false);
            cx.notify();
            return;
        }
        self.begin_transfer(Direction::Upload, Some(block), Some(paths.into()), None, window, cx);
    }

    fn begin_transfer(
        &mut self,
        direction: Direction,
        block: Option<String>,
        dropped: Option<Arc<[PathBuf]>>,
        location: Option<Location>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.file_transfer.running_page() {
            if !self.file_transfer.job.as_ref().is_some_and(Job::settling) {
                self.open_palette(Mode::Transfer(page), window, cx);
            }
            return;
        }
        match self.file_transfer.waiting {
            Some((flow, Wait::Chooser)) => {
                self.open_palette(Mode::Transfer(Page::Chooser { flow, direction }), window, cx);
                return;
            }
            Some((_, Wait::Work)) => return,
            None => {}
        }
        if dropped.is_none()
            && let Some(why) = self.transfer_unavailable(block.as_deref())
        {
            self.toast(why.message(), false);
            cx.notify();
            return;
        }
        let (Some(block), Some(ctl)) = (block, self.installed_control().cloned()) else { return };
        let terminal = self.activity.terminals.get(&block);
        let binding = Binding {
            connection: self.accepted_epoch(),
            client: ctl.client_id.clone(),
            server: self.endpoint().to_owned(),
            session: self.shown_id().to_owned(),
            block: block.clone(),
            host: self.transfer_host(),
            home: terminal.and_then(|t| t.home.clone()).unwrap_or_default(),
        };
        let reported = terminal.and_then(|t| t.cwd.clone());
        crate::updates::idle::interrupt(cx);
        let flow = self.file_transfer.wait(Wait::Work);
        let (connection, session) = (binding.connection, binding.session.clone());
        let task = self.rt.spawn(async move {
            fs_transfer::check_support(&ctl, connection).await?;
            // A download's browser reads the directory as it opens. An
            // upload needs it now, and asks once more before giving up on it.
            if reported.is_some() || direction == Direction::Download {
                return Ok(reported);
            }
            let method = format!("{}process", session::TERMINAL_CREATOR);
            let payload = json!({"session_id": session, "block_id": block, "args": {}});
            let process = ctl.call_on_connection(connection, &method, payload).await.ok();
            anyhow::Ok(process.as_ref().and_then(session::shell_cwd))
        });
        cx.spawn_in(window, async move |this, cx| {
            let checked = task.await;
            let _ = this.update_in(cx, |ws, window, cx| {
                if !ws.file_transfer.waited(flow) || !crate::server_restart::is_window_root(window, cx) {
                    return;
                }
                let dir = match checked {
                    Ok(Ok(dir)) => dir,
                    Ok(Err(e)) => return ws.transfer_refused(binding.connection, &e, cx),
                    Err(_) => return,
                };
                ws.file_transfer.creator = Some((binding.connection, CreatorState::Offered));
                if ws.current_transfer_control(&binding, cx).is_none() {
                    return;
                }
                let browse = BrowseTransfer { binding, dropped, location };
                match (direction, dir) {
                    (Direction::Upload, Some(dir)) => ws.upload_into(browse, dir, window, cx),
                    // The pane hasn't said where it is: ask, on its server.
                    (Direction::Upload, None) => ws.browse_for_transfer(Purpose::UploadTo, browse, window, cx),
                    (Direction::Download | Direction::Drop, _) => {
                        ws.browse_for_transfer(Purpose::Download, browse, window, cx)
                    }
                }
            });
        })
        .detach();
    }

    fn transfer_refused(&mut self, connection: u64, e: &anyhow::Error, cx: &mut Context<Self>) {
        match e.downcast_ref::<Unsupported>() {
            Some(Unsupported::Revision(_)) => self.toast(Unavailable::RequiresRevision.message(), false),
            Some(Unsupported::NoCreator) => {
                self.file_transfer.creator = Some((connection, CreatorState::Missing));
                self.toast(Unavailable::NoCreator.message(), false);
            }
            Some(Unsupported::UnavailableCreator) => {
                self.file_transfer.creator = Some((connection, CreatorState::Unavailable));
                self.toast(Unavailable::CreatorDown.message(), false);
            }
            None => self.toast(format!("Couldn't check for file copying: {e:#}"), true),
        }
        cx.notify();
    }

    fn browse_for_transfer(
        &mut self,
        purpose: Purpose,
        browse: BrowseTransfer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_transfer.browse = Some(browse);
        self.open_palette(Mode::Dirs(purpose), window, cx);
        self.file_transfer.browse = None;
    }

    /// The pane reported a directory, or the user chose one on its server.
    pub(crate) fn upload_into(
        &mut self,
        BrowseTransfer { binding, dropped, .. }: BrowseTransfer,
        dir: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.current_transfer_control(&binding, cx).is_none() {
            return;
        }
        if let Some(paths) = dropped {
            self.prepare_upload(binding, dir, paths, window, cx);
        } else {
            self.open_palette(Mode::Transfer(Page::Source { binding, dir }), window, cx);
        }
    }

    pub(super) fn discard_file_export(&mut self) {
        let Some(ready) = self.file_transfer.ready_export.take() else { return };
        if self.file_transfer.job.as_ref().is_some_and(|job| job.id == ready.job) {
            self.file_transfer.clear_job();
        }
        self.rt.spawn_blocking(move || drop(ready));
    }

    pub(super) fn confirm_file_export(
        &mut self,
        download: ExportDownload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_transfer.running().is_some() || self.file_transfer.waiting.is_some() {
            self.toast("Finish the current transfer first", false);
            cx.notify();
            return;
        }
        let Some(ctl) = self.installed_control() else { return };
        let binding = Binding {
            connection: self.accepted_epoch(),
            client: ctl.client_id.clone(),
            server: self.endpoint().to_owned(),
            session: self.shown_id().to_owned(),
            block: download.block().to_owned(),
            host: self.pane_host_label(download.block()).map(str::to_owned).unwrap_or_else(|| self.transfer_host()),
            home: String::new(),
        };
        let offer = Offer {
            id: self.file_transfer.next(),
            binding,
            dir: download.folder().to_owned(),
            what: What::Export(download),
        };
        self.open_palette(Mode::Transfer(Page::Confirm(Box::new(offer))), window, cx);
    }

    /// The browser chose what to download. It is saved in Downloads unless
    /// the confirmation is sent to another folder.
    pub(crate) fn offer_download(
        &mut self,
        binding: Binding,
        dir: String,
        names: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if names.is_empty() || self.current_transfer_control(&binding, cx).is_none() {
            return;
        }
        let to = match crate::open_download::downloads_dir() {
            Ok(to) => to,
            Err(e) => {
                self.toast(format!("{e:#}"), true);
                cx.notify();
                return;
            }
        };
        let offer = Offer { id: self.file_transfer.next(), binding, dir, what: What::Download { names, to } };
        self.open_palette(Mode::Transfer(Page::Confirm(Box::new(offer))), window, cx);
    }

    /// Runs the row chosen on a transfer's page, which has closed.
    pub(crate) fn transfer_choice(&mut self, page: Page, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        match (page, choice) {
            (Page::Source { binding, dir }, Choice::Files) => self.choose_upload(binding, dir, false, window, cx),
            (Page::Source { binding, dir }, Choice::Folders) => self.choose_upload(binding, dir, true, window, cx),
            (Page::Confirm(offer), Choice::Start) => self.run_transfer(*offer, cx),
            (Page::Confirm(offer), Choice::OtherFolder) => self.choose_download_folder(*offer, window, cx),
            (Page::Running { id, .. }, Choice::Stop) => self.cancel_transfer(id, cx),
            (Page::Leave { change, .. }, Choice::Leave) => match change {
                HostChange::CloseWindow => self.close_after_transfer(window, cx),
                HostChange::Quit => self.quit_after_transfers(cx),
                HostChange::Switch { server, host_name, target, sidebar_close } => {
                    if !self.is_configured_target(&server) || self.settings.is_host_paused(&server) {
                        self.toast(format!("{host_name} is no longer available"), true);
                        cx.notify();
                        return;
                    }
                    self.stop_transfer(false, cx);
                    self.switch_host_with_close(server, host_name, target, sidebar_close, window, cx);
                }
                HostChange::ObservedPlace { canonical, session, tab, cycle, .. } => {
                    let Some(host) = self.observed_place_host(&canonical, &session, tab.as_deref()).cloned() else {
                        self.toast("That result is no longer available. Search again.", false);
                        cx.notify();
                        return;
                    };
                    if cycle && !self.cycle_target_available(&canonical, &session) {
                        self.toast("That session is no longer available.", false);
                        cx.notify();
                        return;
                    }
                    self.stop_transfer(false, cx);
                    if cycle {
                        self.cycle_to_host(&host, session, window, cx);
                    } else {
                        self.choose_sidebar_host_target(&host, session, tab, window, cx);
                    }
                }
                HostChange::Reopen(opening) => {
                    self.stop_transfer(false, cx);
                    self.reopen_host(opening, window, cx);
                }
            },
            _ => {}
        }
    }

    pub(super) fn take_transfer_notice(&mut self, cx: &mut Context<Self>) -> Transfers {
        // Automatic fallback can also replace a root after disconnecting it.
        self.stop_transfer(true, cx);
        self.file_transfer.take_switch_notice()
    }

    pub(super) fn restore_transfer_notice(&mut self, transfers: Transfers, cx: &mut Context<Self>) {
        self.file_transfer = transfers;
        if let Some(Job { id, state: State::Ended { at, ended, .. }, .. }) = &self.file_transfer.job
            && ended.tone != Tone::Failed
        {
            Self::schedule_transfer_dismissal(*id, *at, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::Action;

    pub(super) fn binding() -> Binding {
        Binding {
            connection: 7,
            client: "client-1".into(),
            server: "https://studio.example".into(),
            session: "s1".into(),
            block: "pane-a".into(),
            host: "Studio".into(),
            home: "/home/u".into(),
        }
    }

    fn shown() -> Shown<'static> {
        Shown {
            connection: Some(7),
            client: "client-1",
            server: "https://studio.example",
            session: "s1",
            switching: false,
            pane: true,
        }
    }

    #[::core::prelude::v1::test]
    fn a_binding_holds_while_the_window_shows_what_it_was_made_for() {
        let b = binding();
        // Focus isn't part of what is checked: the job stays with its pane.
        assert_eq!(b.stale(shown()), None);
        assert_eq!(b.stale(Shown { connection: Some(8), ..shown() }), Some(Stale::Connection), "a reconnect");
        assert_eq!(b.stale(Shown { connection: None, ..shown() }), Some(Stale::Connection), "a disconnect");
        assert_eq!(b.stale(Shown { client: "client-2", ..shown() }), Some(Stale::Connection));
        assert_eq!(b.stale(Shown { server: "https://other.example", ..shown() }), Some(Stale::Connection));
        assert_eq!(b.stale(Shown { session: "s2", ..shown() }), Some(Stale::Session));
        assert_eq!(b.stale(Shown { switching: true, ..shown() }), Some(Stale::Session));
        assert_eq!(b.stale(Shown { pane: false, ..shown() }), Some(Stale::Pane));
        for stale in [Stale::Connection, Stale::Session, Stale::Pane] {
            assert!(stale.message("Studio").ends_with("Nothing was sent."));
        }
    }

    pub(super) fn titles(page: &Page) -> Vec<String> {
        page.rows().0.into_iter().map(|i| i.title).collect()
    }

    pub(super) fn label(direction: Direction) -> Label {
        Label {
            direction,
            what: "2 items".into(),
            paths_to_type: 2,
            host: "Studio".into(),
            dir: "~/src/app".into(),
            home: "/home/u".into(),
        }
    }

    #[::core::prelude::v1::test]
    fn a_card_reports_the_destination_the_error_or_an_unknown_outcome() {
        let up = label(Direction::Upload);
        assert_eq!(up.running(), "Uploading 2 items to Studio");
        assert_eq!(
            up.ended(Outcome::Uploaded("/home/u/src/app".into())),
            Ended {
                accessible_message: "Upload complete",
                text: "Uploaded 2 items to Studio".into(),
                detail: Some("~/src/app".into()),
                skipped_note: None,
                local_download: None,
                tone: Tone::Done,
            }
        );
        let down = label(Direction::Download);
        assert_eq!(down.running(), "Downloading 2 items from Studio");
        let saved = down.ended(Outcome::Downloaded { path: "/data/inbox/app (2)".into(), skipped_links: 0 });
        assert_eq!(
            (saved.text.as_str(), saved.detail.as_deref(), saved.skipped_note),
            ("Downloaded 2 items from Studio", Some("/data/inbox/app (2)"), None)
        );
        let failed = down.ended(Outcome::Failed("not_found".into()));
        assert_eq!(
            (failed.text.as_str(), failed.detail.as_deref(), failed.tone),
            ("Download failed", Some("not_found"), Tone::Failed)
        );
        let unknown = up.ended(Outcome::Unknown);
        assert_eq!(unknown.text, "Upload sent, but its outcome is unknown");
        assert_eq!(unknown.tone, Tone::Failed);
        assert!(unknown.detail.unwrap().contains("wasn't sent again"));
        let failed = up.ended(Outcome::UploadWriteFailed("Permission denied.".into()));
        assert_eq!(failed.text, "Upload failed while finishing");
        assert_eq!(failed.tone, Tone::Failed);
        assert!(failed.detail.unwrap().contains("Some files may have changed. Check ~/src/app on Studio"));
        assert_eq!(up.ended(Outcome::Cancelled).text, "Upload cancelled");
        assert_eq!(up.ended(Outcome::Disconnected).detail.as_deref(), Some("The connection to Studio changed."));
    }

    #[::core::prelude::v1::test]
    fn transfer_announcements_only_describe_the_outcome() {
        let private = "private.example.invalid /private/folder program-output";
        for (direction, outcome, expected) in [
            (Direction::Upload, Outcome::Uploaded(private.into()), "Upload complete"),
            (
                Direction::Upload,
                Outcome::UploadWriteFailed(private.into()),
                "Upload failed. Some files may have changed.",
            ),
            (Direction::Upload, Outcome::Unknown, "Upload outcome unknown"),
            (Direction::Upload, Outcome::Cancelled, "Upload cancelled"),
            (Direction::Upload, Outcome::Disconnected, "Upload stopped. Connection changed."),
            (Direction::Download, Outcome::Downloaded { path: private.into(), skipped_links: 0 }, "Download complete"),
            (
                Direction::Download,
                Outcome::Downloaded { path: private.into(), skipped_links: 1 },
                "Download complete. Some links were skipped.",
            ),
            (Direction::Download, Outcome::Failed(private.into()), "Download failed"),
            (Direction::Download, Outcome::Cancelled, "Download cancelled"),
            (Direction::Download, Outcome::Disconnected, "Download stopped. Connection changed."),
        ] {
            assert_eq!(label(direction).ended(outcome).accessible_message, expected);
        }
    }

    #[::core::prelude::v1::test]
    fn a_download_card_counts_skipped_links() {
        let down = Label { what: "proj".into(), ..label(Direction::Download) };
        for (skipped_links, detail) in
            [(1, "/data/inbox/proj. 1 link was left out."), (2, "/data/inbox/proj. 2 links were left out.")]
        {
            let saved = down.ended(Outcome::Downloaded { path: "/data/inbox/proj".into(), skipped_links });
            let caption = format!("{} {}", saved.detail.unwrap(), saved.skipped_note.unwrap());
            assert_eq!(
                (saved.text.as_str(), caption.as_str(), saved.tone),
                ("Downloaded proj from Studio", detail, Tone::Done)
            );
        }
    }

    #[::core::prelude::v1::test]
    fn transfer_errors_preserve_final_upload_outcomes() {
        let lost = anyhow::Error::new(fs_transfer::OutcomeUnknown("connection lost".into())).context("uploading");
        assert_eq!(Outcome::of_error(&lost), Outcome::Unknown);
        let failed = anyhow::Error::new(fs_transfer::UploadWriteFailed("permission denied".into()));
        assert_eq!(Outcome::of_error(&failed), Outcome::UploadWriteFailed("Permission denied.".into()));
        assert_eq!(Outcome::of_error(&anyhow::anyhow!("no space")), Outcome::Failed("No space.".into()));
        let repeated = anyhow::anyhow!("Broken pipe (os error 32)").context("IO error: Broken pipe (os error 32)");
        assert_eq!(
            reason(&repeated.context("the download stopped")),
            "The download stopped: IO error: Broken pipe (os error 32)."
        );
        let over = anyhow::Error::new(
            LIMITS.check(fs_transfer::Counts { roots: 1, entries: 1, size: 198_000_000 }, None).unwrap_err(),
        );
        assert_eq!(reason(&over.context("reading")), "One transfer carries at most 100 MiB.");
        let many = LIMITS.check(fs_transfer::Counts { roots: 1, entries: 5000, size: 0 }, None).unwrap_err();
        assert_eq!(reason(&many.into()), "One transfer carries at most 4096 files, folders and links.");
        // Stopping an upload after its last byte can't promise it wasn't written.
        for disconnected in [false, true] {
            assert_eq!(Outcome::stopped(true, disconnected), Outcome::Unknown);
        }
        assert_eq!(Outcome::stopped(false, true), Outcome::Disconnected);
        assert_eq!(Outcome::stopped(false, false), Outcome::Cancelled);
    }

    #[::core::prelude::v1::test]
    fn switching_or_reopening_asks_first_and_carries_an_unknown_upload_to_the_new_root() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        for (change, label_text) in [
            (
                HostChange::Switch {
                    server: "unix:///lab/other.sock".into(),
                    host_name: "Other Lab".into(),
                    target: session::HostTarget::ExactTab {
                        id: "s2".into(),
                        label: "fixture".into(),
                        window: "w1".into(),
                    },
                    sidebar_close: Some(("s2".into(), "w1".into())),
                },
                "Switch Anyway",
            ),
            (HostChange::Reopen(Opening::Restore("s1".into())), "Reopen Anyway"),
            (
                HostChange::Reopen(Opening::Exact(
                    crate::workspace::ExactOpening::from_target(&session::HostTarget::ExactPane {
                        id: "s2".into(),
                        label: "Work".into(),
                        block: "b1".into(),
                    })
                    .unwrap(),
                )),
                "Reopen Anyway",
            ),
        ] {
            let copying = Progress { phase: Phase::Copying, done: 0, total: 1 };
            let (_tx, progress) = watch::channel(copying);
            let task = rt.spawn(std::future::pending());
            let commit = Arc::new(TransferCommit::default());
            let mut old = Transfers::default();
            let id = old.next();
            old.job = Some(Job {
                id,
                connection: 7,
                label: label(Direction::Upload),
                state: State::Running {
                    progress,
                    seen: copying,
                    commit: commit.clone(),
                    settling: false,
                    stopping: None,
                    task: TransferTask::new(task, commit),
                },
            });
            let page = old.host_change_page(change.clone()).unwrap();
            assert_eq!(page, Page::Leave { direction: Direction::Upload, change: change.clone() });
            assert_eq!(titles(&page), ["Keep Going", label_text]);
            assert_eq!(page.rows().0[0].action, Action::Back);
            assert_eq!(old.running(), Some(Direction::Upload));
            assert_eq!(page.rows().0[1].action, Action::Transfer(Choice::Leave));

            let job = old.job.as_mut().unwrap();
            assert_eq!(job.stop_outcome(StopReason::Leave), Some(Outcome::Cancelled));
            let State::Running { task, .. } = &job.state else { panic!("expected running job") };
            let result = task.result.clone();
            assert!(!job.end(Outcome::stopped(true, false), true, Instant::now()));
            assert_eq!(rt.block_on(result), None);
            assert!(old.host_change_page(change).is_none());
            let mut new_root = old.take_switch_notice();
            assert!(old.job.is_none());
            let State::Ended { ended, .. } = &new_root.job.as_ref().unwrap().state else { panic!("expected notice") };
            assert_eq!(ended.text, "Upload sent, but its outcome is unknown");
            assert!(ended.detail.as_ref().unwrap().contains("Check ~/src/app on Studio first"));
            assert_ne!(new_root.next(), id);
        }
    }

    #[::core::prelude::v1::test]
    fn anything_revalidates_the_host_and_tab_before_stopping_a_transfer() {
        use crate::workspace::{host_sidebar::tests::seed_fold_workspace, tests::with_test_workspace};

        with_test_workspace(
            module_path!(),
            "anything_revalidates_the_host_and_tab_before_stopping_a_transfer",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        let canonical = "/builder.sock";
                        let copying = Progress { phase: Phase::Copying, done: 0, total: 1 };
                        let (_tx, progress) = watch::channel(copying);
                        let task = ws.rt.spawn(std::future::pending());
                        let commit = Arc::new(TransferCommit::default());
                        ws.file_transfer.job = Some(Job {
                            id: 1,
                            connection: 7,
                            label: label(Direction::Upload),
                            state: State::Running {
                                progress,
                                seen: copying,
                                commit: commit.clone(),
                                settling: false,
                                stopping: None,
                                task: TransferTask::new(task, commit),
                            },
                        });
                        for remove_host in [false, true] {
                            seed_fold_workspace(ws, "unix:///builder.sock");
                            ws.choose_observed_place(canonical, "same".into(), Some("w".into()), window, cx);
                            let palette = ws.palette.as_mut().unwrap();
                            assert!(matches!(
                                palette.mode,
                                Mode::Transfer(Page::Leave { change: HostChange::ObservedPlace { .. }, .. })
                            ));
                            palette.move_selection(1);
                            if remove_host {
                                ws.settings.remote_hosts.retain(|host| host.id != "builder");
                            } else {
                                ws.sidebar_tab_missing(canonical, "same", "w", 2);
                            }
                            ws.palette_accept(window, cx);
                            ws.run_pending(window, cx);
                            assert_eq!(
                                ws.toast.as_ref().unwrap().text.as_ref(),
                                "That result is no longer available. Search again."
                            );
                            assert_eq!(ws.file_transfer.running(), Some(Direction::Upload));
                            let State::Running { task, .. } = &ws.file_transfer.job.as_ref().unwrap().state else {
                                panic!("expected running job");
                            };
                            assert!(!task.abort.is_finished());
                            assert!(ws.switches.host.is_none());
                        }
                    })
                    .unwrap();
            },
        );
    }
}
