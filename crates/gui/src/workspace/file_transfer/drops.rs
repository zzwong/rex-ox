//! Pathless drops from the desktop or another pane. Only a terminal types the resulting paths.

mod browser;

use std::rc::Rc;

use futures::future::BoxFuture;
use rex_core::{
    terminal_drop::{Destination, DropPlan, Failure},
    upload,
};
use tokio::sync::oneshot;

use super::*;
use crate::workspace::insert_file::{DROP_STOPPED, FileTarget};

enum Input {
    Desktop { paths: Vec<PathBuf>, uploads: bool },
    Browser(Box<browser::Read>),
}

/// A copy shorter than this shows no card.
const QUIET: Duration = Duration::from_millis(400);
/// The most of the server's own words that a card repeats.
const REFUSAL_CHARS: usize = 300;

/// How a drop ended, when that differs from other transfers.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum DropEnd {
    Filed,
    Typed {
        /// Links and special files left out of the folders.
        skipped: u64,
    },
    /// The dropped files couldn't be read, or are too many or too large.
    NotRead(String),
    Refused(String),
    PaneClosed,
    /// Rex dropped what it had been sent.
    Stopped(String),
}

impl fmt::Debug for DropEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Names and the server's words are for the card, not diagnostics.
        match self {
            Self::Filed => f.write_str("Filed"),
            Self::Typed { skipped } => f.debug_struct("Typed").field("skipped", skipped).finish(),
            Self::NotRead(_) => f.write_str("NotRead"),
            Self::Refused(_) => f.write_str("Refused"),
            Self::PaneClosed => f.write_str("PaneClosed"),
            Self::Stopped(_) => f.write_str("Stopped"),
        }
    }
}

impl DropEnd {
    pub(super) fn accessible_message(&self) -> &'static str {
        match self {
            Self::Filed => "Copied to the file browser",
            Self::Typed { .. } => "Drop complete. Some links or special files were left out.",
            Self::NotRead(_) => "Drop failed. Nothing was copied.",
            Self::Refused(_) => "Rex refused the drop",
            Self::PaneClosed => "Drop stopped. The pane closed.",
            Self::Stopped(_) => "Drop failed",
        }
    }
}

impl Outcome {
    fn of_drop(result: Result<(), Failure>, skipped: u64) -> Self {
        Self::Drop(match result {
            Ok(()) => DropEnd::Typed { skipped },
            Err(Failure::Refused(why)) => DropEnd::Refused(refusal(&why)),
            Err(Failure::BadReply) => DropEnd::Stopped("Rex didn't answer as expected.".to_owned()),
            Err(Failure::PaneClosed) => DropEnd::PaneClosed,
            Err(Failure::Stopped) => DropEnd::Stopped("Rex stopped the copy.".to_owned()),
            Err(Failure::Local(e)) => DropEnd::Stopped(reason(&e)),
            Err(Failure::Unknown(_)) => return Self::Unknown,
        })
    }
}

fn refusal(why: &str) -> String {
    let mut text: String = why.chars().map(|c| if dirs::unsafe_to_type(c) { ' ' } else { c }).collect();
    if let Some((end, _)) = text.char_indices().nth(REFUSAL_CHARS) {
        text.truncate(end);
        text.push('…');
        return text;
    }
    sentence(text)
}

fn unread(e: &anyhow::Error) -> String {
    match e.downcast_ref::<fs_transfer::OverLimit>() {
        Some(over) if over.limit == terminal_drop::LIMITS.content => "A drop can copy up to 1 GiB.".to_owned(),
        Some(_) => "A drop can copy up to 25,000 files and folders.".to_owned(),
        None => reason(e),
    }
}

/// The files as an upload sends them, if Rex would take them all.
fn uploadable(paths: &[PathBuf]) -> Option<Vec<upload::Outgoing>> {
    upload::outgoing(paths).ok().filter(|files| files.iter().all(|file| file.size <= upload::MAX_FILE))
}

/// A drop's card once it has ended.
pub(super) fn ended(label: &Label, outcome: Outcome) -> (String, Option<String>, Tone) {
    let unchanged = if label.paths_to_type == 0 { "Check the receiving folder." } else { "Nothing was typed." };
    let nothing = |why: &str| Some(format!("{why} {unchanged}"));
    let (text, detail, tone) = match outcome {
        Outcome::Drop(DropEnd::Filed) => return (format!("Copied {} to {}", label.what, label.host), None, Tone::Done),
        Outcome::Drop(DropEnd::Typed { skipped }) => {
            let left_out = match skipped {
                1 => "1 link or special file was left out.".to_owned(),
                n => format!("{n} links or special files were left out."),
            };
            return (format!("Copied {} to {}", label.what, label.host), Some(left_out), Tone::Done);
        }
        Outcome::Drop(DropEnd::NotRead(why)) => ("Nothing was copied", Some(why), Tone::Failed),
        Outcome::Drop(DropEnd::Refused(why)) => ("Rex refused the drop", Some(why), Tone::Failed),
        Outcome::Drop(DropEnd::PaneClosed) => ("Drop stopped", nothing("The pane closed."), Tone::Failed),
        Outcome::Drop(DropEnd::Stopped(why)) | Outcome::Failed(why) => ("Drop failed", nothing(&why), Tone::Failed),
        Outcome::Disconnected => ("Drop stopped", nothing("The connection to Rex changed."), Tone::Failed),
        Outcome::Cancelled => ("Drop cancelled", Some(unchanged.to_owned()), Tone::Plain),
        _ => (
            "Drop sent, but its outcome is unknown",
            Some("Rex didn't confirm it and it wasn't sent again. Check the pane first.".to_owned()),
            Tone::Failed,
        ),
    };
    (text.to_owned(), detail, tone)
}

impl Workspace {
    /// Whether another transfer keeps a drop from starting in this window.
    pub(in crate::workspace) fn transfer_busy(&self, cx: &App) -> bool {
        self.transfer_exit_pending(cx) || self.file_transfer.running().is_some()
    }

    /// Reads the dropped files, checks the target once more, and copies them. With `uploads`, they are uploaded as
    /// **Insert File…** does if Rex refuses the drop.
    pub(in crate::workspace) fn run_drop(
        &mut self,
        target: Rc<FileTarget>,
        paths: Vec<PathBuf>,
        uploads: bool,
        cx: &mut Context<Self>,
    ) {
        let names =
            paths.iter().map(|p| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()).collect();
        self.run_drop_job(target, names, Input::Desktop { paths, uploads }, None, cx);
    }

    fn run_drop_job(
        &mut self,
        target: Rc<FileTarget>,
        names: Vec<String>,
        input: Input,
        guard: Option<crate::workspace::file_drag::CopyGuard>,
        cx: &mut Context<Self>,
    ) {
        if self.transfer_exit_pending(cx) {
            return;
        }
        if self.file_transfer.running().is_some() {
            self.toast("A transfer is already running in this window", false);
            return cx.notify();
        }
        let guard = guard.map(Rc::new);
        if let Some(guard) = &guard {
            self.file_transfer.inspecting_copy = Rc::downgrade(guard);
        }
        let (destination, uploads) = match &input {
            Input::Desktop { uploads, .. } => (Destination::Terminal, *uploads),
            Input::Browser(read) => (read.destination, false),
        };
        let host = self.pane_host_label(&target.pane.block).map(str::to_owned);
        let label = Label {
            direction: Direction::Drop,
            what: counted(&names),
            paths_to_type: if destination == Destination::Browser { 0 } else { names.len() },
            host: host.unwrap_or_else(|| self.transfer_host()),
            dir: String::new(),
            home: String::new(),
        };
        let (progress, seen) = watch::channel(Progress { phase: Phase::Preparing, done: 0, total: 0 });
        let commit = Arc::new(TransferCommit::default());
        let (read, plan) = oneshot::channel();
        let (send, sending) = oneshot::channel::<BoxFuture<'static, Result<(), Failure>>>();
        let (refuse, refused) = oneshot::channel();
        let task = self.rt.spawn({
            let commit = commit.clone();
            let reading = progress.clone();
            async move {
                let (plan, _staging, again) = match input {
                    Input::Browser(source) => match source.prepare(&commit, &reading).await {
                        Ok((plan, staging)) => (plan, Some(staging), None),
                        Err(e) => return Ok(Outcome::Drop(DropEnd::NotRead(refusal(&reason(&e))))),
                    },
                    Input::Desktop { paths, uploads } => {
                        let again = uploads.then(|| paths.clone());
                        match tokio::task::spawn_blocking(move || DropPlan::new(&paths)).await? {
                            Ok(plan) => (plan, None, again),
                            Err(e) => return Ok(Outcome::Drop(DropEnd::NotRead(unread(&e)))),
                        }
                    }
                };
                let skipped = plan.skipped;
                let _ = read.send(plan);
                // Only the window can start the copy, in the turn that checks the pane.
                let Ok(sending) = sending.await else { return Ok(Outcome::Cancelled) };
                let result = sending.await;
                if let (Err(Failure::Refused(_)), Some(paths)) = (&result, again)
                    && let Some(files) = tokio::task::spawn_blocking(move || uploadable(&paths)).await?
                    && refuse.send(files).is_ok()
                {
                    // The window ends this job in the turn that starts the upload.
                    return std::future::pending().await;
                }
                Ok(if commit.cancelled() {
                    Outcome::Cancelled
                } else if result.is_ok() && destination == Destination::Browser {
                    Outcome::Drop(DropEnd::Filed)
                } else {
                    Outcome::of_drop(result, skipped)
                })
            }
        });
        let mut answered = seen.clone();
        let failed = |job: &mut Job| matches!(&job.state, State::Ended { ended, .. } if ended.tone == Tone::Failed);
        if let Some(failure) = self.file_transfer.job.take_if(failed) {
            self.file_transfer.earlier = Some(failure);
        }
        let id = self.start_job(target.pane.connection, label, seen, commit.clone(), task, cx);
        self.track_progress(id, None, cx);
        self.file_transfer.quiet = Some(id);
        cx.spawn(async move |this, cx| {
            let Ok(plan) = plan.await else { return };
            let _ = this.update(cx, |ws, cx| {
                if !ws.file_transfer.is_running(id) {
                    return;
                }
                let ctl = ws
                    .installed_control()
                    .filter(|_| target.is_current_drop(ws) && guard.as_ref().is_none_or(|guard| guard.current(ws)))
                    .cloned();
                let Some(ctl) = ctl else {
                    ws.file_transfer.clear_job();
                    ws.toast(DROP_STOPPED, true);
                    return cx.notify();
                };
                progress.send_modify(|p| {
                    p.done = 0;
                    p.total = plan.size;
                });
                let pane = &target.pane;
                let terminal = terminal_drop::Terminal {
                    ctl: &ctl,
                    connection: pane.connection,
                    server: &pane.server,
                    session: &pane.session,
                    block: &pane.block,
                };
                let sending = terminal_drop::send_to_on_connection(terminal, destination, plan, commit, progress);
                let _ = send.send(Box::pin(sending));
            });
            drop(guard);
            let Ok(files) = refused.await else { return };
            let _ = this.update(cx, |ws, cx| {
                if !ws.file_transfer.is_running(id) {
                    return;
                }
                ws.file_transfer.clear_job();
                if target.is_current_drop(ws) {
                    ws.upload_dropped_files(&target, files, cx);
                } else {
                    ws.toast(DROP_STOPPED, true);
                }
                cx.notify();
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIET).await;
            // An upload shows no card, so none may appear for a drop that Rex can still refuse or has refused.
            if uploads && answered.wait_for(|p| p.phase != Phase::Preparing).await.is_err() {
                return;
            }
            let _ = this.update(cx, |ws, cx| {
                if ws.file_transfer.quiet.take_if(|quiet| *quiet == id).is_some() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;
