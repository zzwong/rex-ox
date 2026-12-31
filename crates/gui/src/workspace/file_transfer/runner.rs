use super::{offers::bundle_name, *};
use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use tokio::task::{AbortHandle, JoinHandle};

pub(super) type TransferResult = Shared<BoxFuture<'static, Option<Outcome>>>;

/// The window owns cancellation, while both the card and exit cleanup can
/// wait for the same worker to finish.
pub(super) struct TransferTask {
    pub(super) abort: AbortHandle,
    pub(super) result: TransferResult,
}

impl TransferTask {
    pub(super) fn new(task: JoinHandle<anyhow::Result<Outcome>>, commit: Arc<TransferCommit>) -> Self {
        let abort = task.abort_handle();
        let result = async move {
            match task.await {
                Ok(Ok(outcome)) => Some(outcome),
                Ok(Err(e)) => Some(Outcome::of_error(&e)),
                Err(e) if e.is_cancelled() => commit.awaiting_block_result().then_some(Outcome::BlockUnconfirmed),
                Err(e) => Some(Outcome::Failed(e.to_string())),
            }
        }
        .boxed()
        .shared();
        Self { abort, result }
    }
}

impl Drop for TransferTask {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

/// How often a running job's card catches up with its progress.
const TICK: Duration = Duration::from_millis(100);

impl Workspace {
    pub(in crate::workspace) fn transfer_reconnect_ready(
        ctl: &Control,
        connection: u64,
        sessions: &[session::SessionEntry],
    ) {
        fs_transfer::reconnect_ready(ctl, connection, sessions.iter().map(|session| session.id.clone()));
    }

    /// Starts the confirmed job on the connection it was bound to. The
    /// window runs one at a time.
    pub(super) fn run_transfer(&mut self, offer: Offer, cx: &mut Context<Self>) {
        if self.transfer_exit_pending(cx) {
            return;
        }
        let Some(ctl) = self.current_transfer_control(&offer.binding, cx) else { return };
        if self.file_transfer.running().is_some() {
            self.toast("A transfer is already running in this window", false);
            cx.notify();
            return;
        }
        if let What::Export(download) = &offer.what {
            if !download.current(self) || self.file_transfer.waiting.is_some() {
                self.toast("The file browser changed. Nothing was downloaded.", true);
                cx.notify();
                return;
            }
            self.discard_file_export();
        }
        let label = Label {
            direction: offer.direction(),
            what: counted(offer.names()),
            paths_to_type: 0,
            host: offer.binding.host.clone(),
            dir: dirs::abbreviate(&offer.dir, &offer.binding.home),
            home: offer.binding.home.clone(),
        };
        let Offer { binding, dir, what, .. } = offer;
        let total = match &what {
            What::Upload { plan, .. } => plan.counts.size,
            What::Download { .. } | What::Export(_) => 0,
        };
        let export = match &what {
            What::Export(download) => Some(download.clone()),
            _ => None,
        };
        let start = Progress { phase: Phase::Preparing, done: 0, total };
        let (tx, rx) = watch::channel(start);
        let connection = binding.connection;
        let commit = Arc::new(if matches!(what, What::Export(_)) {
            TransferCommit::tracking_download_writes()
        } else {
            TransferCommit::default()
        });
        let worker_commit = commit.clone();
        let task = self.rt.spawn(async move {
            let target = fs_transfer::Target {
                ctl: &ctl,
                connection,
                server: &binding.server,
                session: &binding.session,
                working_dir: &dir,
            };
            let report = move |p: Progress| {
                tx.send_replace(p);
            };
            let result = match what {
                What::Export(download) => {
                    let from = terminal_drop::Terminal {
                        ctl: &ctl,
                        connection,
                        server: &binding.server,
                        session: &binding.session,
                        block: &binding.block,
                    };
                    // The stream can fail with private paths or a source ref in the error.
                    let result = download.download(from, worker_commit.clone(), report).await.map_err(|error| {
                        if error.is::<fs_transfer::OverLimit>() {
                            reason(&error)
                        } else {
                            "Couldn’t prepare a private copy. Check the item and your runtime folder.".into()
                        }
                    });
                    Ok(if worker_commit.cancelled() { Outcome::Cancelled } else { Outcome::Export(result) })
                }
                What::Upload { plan, .. } => {
                    fs_transfer::upload_with_commit(target, &plan, None, &worker_commit, report)
                        .await
                        .map(|u| Outcome::Uploaded(u.path))
                }
                What::Download { names, to } => {
                    let folder = to.clone();
                    tokio::task::spawn_blocking(move || std::fs::create_dir_all(folder)).await??;
                    // Rex globs the full path, including the block's working directory for relative arguments.
                    let paths: Vec<_> =
                        names.iter().map(|name| fs_transfer::literal_download_arg(&dirs::join(&dir, name))).collect();
                    fs_transfer::download_with_commit(
                        target,
                        &paths,
                        &to,
                        &bundle_name(&dir),
                        worker_commit.clone(),
                        report,
                    )
                    .await
                    .map(|d| Outcome::Downloaded { path: d.path, skipped_links: d.skipped_links })
                }
            };
            if worker_commit.cancelled() && result.as_ref().is_err_and(|e| !block_create_unconfirmed(e)) {
                Ok(Outcome::Cancelled)
            } else {
                result
            }
        });
        let id = self.start_job(connection, label, rx, commit, task, cx);
        self.track_progress(id, export, cx);
    }

    pub(super) fn start_job(
        &mut self,
        connection: u64,
        label: Label,
        progress: watch::Receiver<Progress>,
        commit: Arc<TransferCommit>,
        task: JoinHandle<anyhow::Result<Outcome>>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let id = self.file_transfer.next();
        let task = TransferTask::new(task, commit.clone());
        let result = task.result.clone();
        Self::track_transfer_cleanup(result.clone(), commit.clone(), cx);
        let seen = *progress.borrow();
        let state = State::Running { progress, seen, commit, settling: false, stopping: None, task };
        self.file_transfer.job = Some(Job { id, connection, label, state });
        self.file_transfer.cleanups.retain(|cleanup| !cleanup.is_finished());
        let window = self.surface.window_handle.downcast::<Self>().expect("workspace window");
        cx.spawn(async move |_, cx| {
            let Some(outcome) = result.await else { return };
            // The action that stopped the job may have replaced the workspace
            // after the result arrived on the worker, but before this callback.
            let _ = cx.update(|cx| {
                window.update(cx, |ws, window, cx| {
                    ws.transfer_ended(id, outcome, cx);
                    ws.sync_upload_palette(window, cx);
                })
            });
        })
        .detach();
        cx.notify();
        id
    }

    pub(super) fn track_progress(&self, id: u64, export: Option<ExportDownload>, cx: &mut Context<Self>) {
        let window = self.surface.window_handle.downcast::<Self>().expect("workspace window");
        cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let running = cx.update(|cx| {
                    window.update(cx, |ws, window, cx| {
                        if ws.file_transfer.is_running(id) && export.as_ref().is_some_and(|d| !d.current(ws)) {
                            ws.stop_transfer(false, cx);
                        }
                        let running = ws.transfer_tick(id, cx);
                        ws.sync_upload_palette(window, cx);
                        running
                    })
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Reports a transfer that failed before it could be confirmed, on the
    /// card a job's failure would use: the reason can be longer than a
    /// toast's one line.
    pub(super) fn transfer_not_started(
        &mut self,
        direction: Direction,
        binding: &Binding,
        why: String,
        cx: &mut Context<Self>,
    ) {
        let text = match direction {
            Direction::Upload => "Nothing was uploaded",
            Direction::Download => "Nothing was downloaded",
            Direction::Drop => "Nothing was copied",
        };
        let label = Label {
            direction,
            what: String::new(),
            paths_to_type: 0,
            host: binding.host.clone(),
            dir: String::new(),
            home: binding.home.clone(),
        };
        let ended = Ended {
            accessible_message: direction.failure_message(),
            text: text.to_owned(),
            detail: Some(why),
            skipped_note: None,
            local_download: None,
            tone: Tone::Failed,
        };
        let state = State::Ended { ended, at: Instant::now(), stopped: false };
        self.file_transfer.job =
            Some(Job { id: self.file_transfer.next(), connection: binding.connection, label, state });
        cx.notify();
    }

    /// Shows a running job's progress. False once the job is no longer
    /// running, which ends the ticking.
    fn transfer_tick(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let Some(connection) = self.file_transfer.job.as_ref().filter(|j| j.id == id).map(|j| j.connection) else {
            return false;
        };
        // Resuming control does not resume the job or its data stream.
        if !self.current_control(connection) {
            self.stop_transfer(true, cx);
            return false;
        }
        let Some(Job { state: State::Running { progress, seen, .. }, .. }) = self.file_transfer.job.as_mut() else {
            return false;
        };
        let now = *progress.borrow();
        if now != *seen {
            *seen = now;
            cx.notify();
        }
        true
    }

    fn transfer_ended(&mut self, id: u64, outcome: Outcome, cx: &mut Context<Self>) {
        let live = self.installed_control().filter(|ctl| ctl.is_up()).map(|ctl| ctl.connection());
        // Neither a late error nor a successful private download can replace a cancellation.
        if matches!(outcome, Outcome::Export(_))
            && (!self.file_transfer.is_running(id) || self.transfer_exit_pending(cx))
        {
            return;
        }
        let outcome = match &outcome {
            Outcome::Export(Ok(copy)) if !copy.current(self) => Outcome::Cancelled,
            Outcome::Export(Ok(copy)) => {
                self.file_transfer.ready_export = Some(copy.clone().ready(id, cx));
                outcome
            }
            _ => outcome,
        };
        let Some(job) = self.file_transfer.job.as_mut().filter(|j| j.id == id) else { return };
        if matches!(outcome, Outcome::Downloaded { .. })
            && let State::Running { commit, .. } = &job.state
        {
            self.file_transfer.cleanups.extend(commit.block_cleanup());
        }
        let outcome = match &mut job.state {
            State::Running { commit, .. }
                if job.label.direction != Direction::Download
                    && commit.started()
                    && matches!(outcome, Outcome::Failed(_)) =>
            {
                Outcome::Unknown
            }
            State::Running { stopping, settling, .. }
                if matches!(outcome, Outcome::Cancelled | Outcome::Failed(_) | Outcome::Drop(DropEnd::Stopped(_))) =>
            {
                // A stream that went away with control is different from a file error.
                let gone = !*settling && live != Some(job.connection);
                stopping.take().unwrap_or(if gone { Outcome::Disconnected } else { outcome })
            }
            State::Running { .. } => outcome,
            // A job stopped just as it finished did finish: say what happened.
            State::Ended { stopped: true, .. } if outcome != Outcome::Cancelled => outcome,
            State::Ended { .. } => return,
        };
        if outcome == Outcome::Drop(DropEnd::Typed { skipped: 0 }) {
            // The path on the pane's line is the receipt.
            self.file_transfer.clear_job();
            return cx.notify();
        }
        Self::finish_transfer_card(job, outcome, false, cx);
    }

    fn sync_upload_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(palette) = self.palette.as_mut() else { return };
        let Mode::Transfer(page @ Page::Running { id, direction: Direction::Upload | Direction::Drop, .. }) =
            &palette.mode
        else {
            return;
        };
        match self.file_transfer.running_page() {
            Some(current @ Page::Running { id: current_id, .. }) if current_id == *id => {
                if current != *page {
                    let (rows, placeholder) = current.rows();
                    palette.mode = Mode::Transfer(current);
                    palette.set_placeholder(placeholder.into(), window, cx);
                    palette.input.update(cx, |input, cx| input.set_value("", window, cx));
                    palette.replace_items(rows, cx);
                    cx.notify();
                }
            }
            _ => self.dismiss_palette(window, cx),
        }
    }

    pub(super) fn cancel_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.file_transfer.job.as_ref().is_some_and(|job| job.id == id) {
            self.stop_transfer_job(StopReason::Cancel, cx);
        }
    }

    /// Stops the running job unless the worker still owns a result we need.
    pub(crate) fn stop_transfer(&mut self, disconnected: bool, cx: &mut Context<Self>) {
        self.stop_transfer_job(if disconnected { StopReason::Disconnect } else { StopReason::Leave }, cx);
    }

    fn stop_transfer_job(&mut self, reason: StopReason, cx: &mut Context<Self>) {
        let Some(job) = self.file_transfer.job.as_mut() else { return };
        let Some(outcome) = job.stop_outcome(reason) else {
            if matches!(job.state, State::Running { settling: true, .. }) || job.finishing_upload() {
                cx.notify();
            }
            return;
        };
        Self::finish_transfer_card(job, outcome, true, cx);
    }

    fn finish_transfer_card(job: &mut Job, outcome: Outcome, stopped: bool, cx: &mut Context<Self>) {
        let at = Instant::now();
        let id = job.id;
        let fades = job.end(outcome, stopped, at);
        if job.local_download(at).is_some() {
            folder_reveal::probe(cx);
        }
        cx.notify();
        if fades {
            Self::schedule_transfer_dismissal(id, at, cx);
        }
    }

    pub(super) fn schedule_transfer_dismissal(id: u64, at: Instant, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for deadline in [at + ENDED - FADE, at + ENDED] {
                cx.background_executor().timer(deadline.saturating_duration_since(Instant::now())).await;
                let still_shown = this.update(cx, |ws, cx| {
                    if !ws.file_transfer.job.as_ref().is_some_and(|j| {
                        j.id == id && matches!(j.state, State::Ended { at: ended_at, .. } if ended_at == at)
                    }) {
                        return false;
                    }
                    if deadline == at + ENDED {
                        ws.file_transfer.clear_job();
                    }
                    cx.notify();
                    true
                });
                if !still_shown.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;
