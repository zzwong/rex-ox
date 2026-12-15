//! The one install or version change this process runs at a time.
//!
//! The job belongs to the app, not to About Rex Ox. Closing the window leaves
//! the installer running, and the next About shows the same job or its result.

use std::{ffi::OsString, sync::Arc};

use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
};
use gpui_kit::{prelude::*, *};

use super::{
    Candidate, coordinator, idle,
    install::{self, RunningCopy, Tarball},
    restart,
    runner::{Ended, Phase, Request},
};

type Delivery = Box<dyn FnOnce(Ended, RunningCopy) + Send>;

const BUSY: &str = "Rex Ox is already changing the installed version. Wait for it to finish.";
const UNSTARTED: &str = "Couldn't start the installer. Nothing was switched.";

struct Owner(Entity<Writer>);
impl Global for Owner {}

#[derive(Default)]
pub(crate) struct Writer {
    running: Option<Running>,
    finished: Option<Finished>,
    serial: u64,
    /// The version the installer reported for the release it selected last.
    selected: Option<(OsString, String)>,
    /// Every request asked of the writer, started or not.
    #[cfg(test)]
    pub(crate) requests: Vec<Request>,
}

pub(crate) struct Running {
    /// The install as the job found it.
    copy: Arc<RunningCopy>,
    work: Work,
    relaunch: Option<(Relaunch, oneshot::Receiver<restart::Decision>)>,
    _result: Task<()>,
    _progress: Option<Task<()>>,
}

#[derive(Clone, Copy)]
pub(crate) enum Relaunch {
    Now(crate::attachments::UndoConsent),
    Idle(idle::Ticket),
}

impl Relaunch {
    pub(super) fn undo(self) -> crate::attachments::UndoConsent {
        match self {
            Self::Now(consent) => consent,
            Self::Idle(_) => Default::default(),
        }
    }
}

enum Work {
    Install { offered: String, phase: Phase },
    Rollback,
}

pub(crate) struct Finished {
    /// Tells this result from the one before, for a window that showed that one.
    pub(crate) serial: u64,
    /// The copy as it stands after the job.
    pub(crate) copy: Arc<RunningCopy>,
    pub(crate) message: String,
    pub(crate) refresh_required: bool,
    /// The terminal command for an update the built-in installer refused.
    pub(crate) command: Option<String>,
    /// The job didn't do what it was asked, or can't tell whether it did.
    pub(crate) failed: bool,
}

impl Running {
    pub(crate) fn copy(&self) -> &Arc<RunningCopy> {
        &self.copy
    }

    pub(crate) fn installing(&self) -> bool {
        matches!(self.work, Work::Install { .. })
    }

    pub(crate) fn message(&self) -> String {
        match &self.work {
            Work::Rollback => "Changing the installed version…".into(),
            Work::Install { offered, phase } => install_line(offered, phase),
        }
    }
}

fn install_line(offered: &str, phase: &Phase) -> String {
    match phase {
        Phase::Downloading => format!("Downloading version {offered}…"),
        Phase::Received(bytes) => {
            format!("Downloading version {offered}… {:.1} MiB received.", *bytes as f64 / 1_048_576.0)
        }
        Phase::Prepared => format!("Checking the saved download for version {offered}…"),
        Phase::Installing => format!("Installing version {offered}…"),
    }
}

/// Runs one job on its own thread. An install waits on the installer for as
/// long as its download runs, which must not hold one of GPUI's few
/// background executor threads.
fn spawn_writer(
    run: impl FnOnce(Delivery) + Send + 'static,
) -> std::io::Result<oneshot::Receiver<(Ended, RunningCopy)>> {
    #[cfg(test)]
    if REFUSE_WRITER.get() {
        return Err(std::io::ErrorKind::OutOfMemory.into());
    }
    let (send, receive) = oneshot::channel();
    std::thread::Builder::new().name("rex-update-writer".into()).spawn(move || {
        run(Box::new(move |ended, copy| {
            let _ = send.send((ended, copy));
        }));
    })?;
    Ok(receive)
}

#[cfg(test)]
thread_local! {
    pub(crate) static REFUSE_WRITER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The app's writer, created on first use.
pub(crate) fn writer(cx: &mut App) -> Entity<Writer> {
    if let Some(owner) = cx.try_global::<Owner>() {
        return owner.0.clone();
    }
    let writer = cx.new(|_| Writer::default());
    cx.set_global(Owner(writer.clone()));
    writer
}

/// Whether the app is installing a release right now.
pub(crate) fn installing(cx: &App) -> bool {
    cx.try_global::<Owner>().is_some_and(|owner| owner.0.read(cx).running().is_some_and(Running::installing))
}

impl Writer {
    pub(crate) fn running(&self) -> Option<&Running> {
        self.running.as_ref()
    }

    pub(crate) fn finished(&self) -> Option<&Finished> {
        self.finished.as_ref()
    }

    /// The result a newly opened About still has to show. A new window reads
    /// the install again, so a result that only asked for that is spent.
    pub(crate) fn result_for_new_window(&mut self) -> Option<&Finished> {
        self.finished.take_if(|finished| finished.refresh_required);
        self.finished.as_ref()
    }

    /// Drops the result once the window that showed it has closed, or its
    /// user has moved on to a new check.
    pub(crate) fn forget_result(&mut self, cx: &mut Context<Self>) {
        if self.finished.take().is_some() {
            cx.notify();
        }
    }

    /// The version a job here reported for the release `tarball` selects.
    pub(crate) fn selected_version(&self, tarball: &Tarball) -> Option<&str> {
        self.selected.as_ref().filter(|(release, _)| *release == tarball.selected).map(|(_, version)| version.as_str())
    }

    /// A saved offer must not silently fall back to a fresh download.
    pub(crate) fn install(
        &mut self,
        copy: Arc<RunningCopy>,
        offered: String,
        pinned: Option<Candidate>,
        relaunch: Option<Relaunch>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let (progress, records) = mpsc::unbounded();
        let phase = if pinned.is_some() { Phase::Prepared } else { Phase::Downloading };
        let work = Work::Install { offered: offered.clone(), phase };
        let (commit, pending) = relaunch
            .map(|mode| {
                let (commit, pending) = restart::Commit::new(mode, cx);
                (commit, (mode, pending))
            })
            .unzip();
        self.start(copy, Request::Update, work, Some(records), cx, move |tarball, deliver| {
            let ended = coordinator::install(&tarball, &offered, pinned.as_ref(), commit, |phase| {
                drop(progress.unbounded_send(phase))
            });
            deliver(ended, RunningCopy::detect());
        })?;
        self.running.as_mut().expect("started writer").relaunch = pending;
        Ok(())
    }

    /// Switches back to the release before the selected one, offline.
    pub(crate) fn roll_back(&mut self, copy: Arc<RunningCopy>, cx: &mut Context<Self>) -> Result<(), &'static str> {
        self.start(copy, Request::Rollback, Work::Rollback, None, cx, move |tarball, deliver| {
            let ended = coordinator::rollback(&tarball);
            deliver(ended, RunningCopy::detect());
        })
    }

    fn start(
        &mut self,
        copy: Arc<RunningCopy>,
        request: Request,
        work: Work,
        records: Option<mpsc::UnboundedReceiver<Phase>>,
        cx: &mut Context<Self>,
        run: impl FnOnce(Tarball, Delivery) + Send + 'static,
    ) -> Result<(), &'static str> {
        #[cfg(test)]
        self.requests.push(request);
        if self.running.is_some() {
            return Err(BUSY);
        }
        let tarball = copy.tarball().cloned().ok_or(UNSTARTED)?;
        let receive = spawn_writer(move |deliver| run(tarball, deliver)).map_err(|_| UNSTARTED)?;
        self.begin(copy, request, work, records, receive, cx);
        Ok(())
    }

    fn begin(
        &mut self,
        copy: Arc<RunningCopy>,
        request: Request,
        work: Work,
        records: Option<mpsc::UnboundedReceiver<Phase>>,
        receive: oneshot::Receiver<(Ended, RunningCopy)>,
        cx: &mut Context<Self>,
    ) {
        self.serial += 1;
        let generation = self.serial;
        let result = cx.spawn(async move |this, cx| {
            // A writer that panicked may already have started the script.
            let (ended, copy) = receive.await.unwrap_or_else(|_| (Ended::Unknown, RunningCopy::detect()));
            let _ = this.update(cx, |writer, cx| writer.finish(generation, request, ended, copy, cx));
        });
        let progress = records.map(|mut records| {
            cx.spawn(async move |this, cx| {
                while let Some(phase) = records.next().await {
                    if this.update(cx, |writer, cx| writer.report(generation, phase, cx)).is_err() {
                        return;
                    }
                }
            })
        });
        self.finished = None;
        self.running = Some(Running { copy, work, relaunch: None, _result: result, _progress: progress });
        // The update notice steps aside while an install runs.
        cx.refresh_windows();
        cx.notify();
    }

    fn report(&mut self, generation: u64, next: Phase, cx: &mut Context<Self>) {
        if generation == self.serial
            && let Some(Running { work: Work::Install { phase, .. }, .. }) = &mut self.running
            && next > *phase
        {
            *phase = next;
            cx.notify();
        }
    }

    fn finish(&mut self, generation: u64, request: Request, ended: Ended, copy: RunningCopy, cx: &mut Context<Self>) {
        if generation != self.serial {
            return;
        }
        let Some(job) = self.running.take() else { return };
        if let (Ended::Done { version: Some(version), .. }, Some(tarball)) = (&ended, copy.tarball()) {
            self.selected = Some((tarball.selected.clone(), version.clone()));
        }
        let (mut message, refresh_required) = result_line(request, &ended, &copy);
        let failed = !matches!(ended, Ended::Done { .. });
        // A later release can change what the installer expects. The current
        // installer from the project site may still take the update.
        let command = matches!((request, &ended), (Request::Update, Ended::Refused(_)))
            .then(|| job.copy.tarball().map(|tarball| install::installer_command(tarball, "--update")))
            .flatten();
        if job.installing() {
            if let Ended::Done { version: Some(version), unchanged: false, .. } = &ended {
                super::notice::settled(version, cx);
            }
            let mut restarting = false;
            if let Some((mode, mut receiver)) = job.relaunch {
                let decision = receiver.try_recv().ok().flatten();
                let result = match mode {
                    Relaunch::Idle(ticket) => idle::finish(ticket, &ended, &copy, decision, cx),
                    Relaunch::Now(_) if matches!(ended, Ended::Done { unchanged: false, .. }) => match decision {
                        Some(restart::Decision::Switched(pending)) => pending.restart(&copy, mode, cx).map(|_| true),
                        _ => Err("The selection changed. Reopen About Rex Ox to check."),
                    },
                    Relaunch::Now(_) => Ok(false),
                };
                match result {
                    Ok(handled) => restarting = handled,
                    Err(reason) => message = reason.into(),
                }
            }
            if !restarting && !crate::about::is_open(cx) {
                let text = unattended_line(&ended);
                cx.defer(move |cx| tell_a_workspace(text, failed, cx));
            }
        }
        cx.refresh_windows();
        self.finished =
            Some(Finished { serial: self.serial, copy: Arc::new(copy), message, refresh_required, command, failed });
        cx.notify();
    }
}

/// The line About shows for a finished job, and whether it must read the
/// install again before offering anything. A finished switch leaves the
/// line to the restart prompt, which names the version.
fn result_line(request: Request, ended: &Ended, after: &RunningCopy) -> (String, bool) {
    let restart = after.needs_restart();
    let line = match (request, ended) {
        (Request::Update, Ended::Done { version: Some(version), unchanged: true, .. }) => {
            format!("Version {version} is already installed.")
        }
        (Request::Update, Ended::Done { .. }) if restart => String::new(),
        (Request::Rollback, Ended::Done { version: Some(_), .. }) if restart => String::new(),
        (_, Ended::Done { version: Some(version), .. }) => format!("Version {version} is installed."),
        (Request::Rollback, Ended::Done { .. }) => "The earlier version is installed.".into(),
        (Request::Update, Ended::Done { .. }) => "The update is installed.".into(),
        (_, Ended::Blocked(reason)) => reason.clone(),
        (Request::Update, Ended::Refused(reason)) => format!(
            "The update didn't finish. {} You can run the update command in a terminal instead.",
            reason.as_deref().unwrap_or("Nothing was switched.")
        ),
        (Request::Rollback, Ended::Refused(reason)) => {
            format!("Couldn't change the installed version. {}", reason.as_deref().unwrap_or("Nothing was switched."))
        }
        (Request::Update, Ended::Unstarted) => "Couldn't start the installer. Nothing was switched.".into(),
        (Request::Rollback, Ended::Unstarted) => "Couldn't change the installed version. Nothing was switched.".into(),
        (Request::Update, Ended::Unknown) => {
            let line = "Couldn't confirm whether the update finished. Reopen About Rex Ox to check. Don't try the install again yet.";
            return (line.into(), true);
        }
        (Request::Rollback, Ended::Unknown) => {
            return (
                "Couldn't confirm whether the installed version changed. Reopen About Rex Ox to check.".into(),
                true,
            );
        }
    };
    (line, false)
}

/// What a workspace says when an install ends with About Rex Ox closed.
fn unattended_line(ended: &Ended) -> String {
    let about = crate::ABOUT_REX_OX;
    match ended {
        Ended::Done { version: Some(version), unchanged: true, .. } => {
            format!("Version {version} is already installed.")
        }
        Ended::Done { version: Some(version), .. } => {
            format!("Version {version} is installed. Open {about} to restart.")
        }
        Ended::Done { .. } => format!("The update is installed. Open {about} to restart."),
        Ended::Blocked(reason) => reason.clone(),
        Ended::Unstarted => format!("The update didn't start. Open {about} and check again."),
        Ended::Unknown => format!("Couldn't tell whether the update finished. Open {about} to check."),
        Ended::Refused(_) => format!("The update didn't finish. Open {about} for details."),
    }
}

pub(crate) fn recovered(version: String, cx: &mut App) {
    let previous = env!("CARGO_PKG_VERSION");
    tell_a_workspace(format!("Version {version} didn't open. Rex Ox restored version {previous}."), true, cx);
}

pub(super) fn tell_a_workspace(text: String, danger: bool, cx: &mut App) {
    let workspaces = crate::workspace::workspace_windows(cx);
    let active = cx.active_window().map(|window| window.window_id());
    let Some(workspace) =
        workspaces.iter().find(|workspace| Some(workspace.window_id()) == active).or_else(|| workspaces.first())
    else {
        return;
    };
    let _ = workspace.update(cx, |workspace, _, cx| {
        workspace.toast_wrapped(text, danger);
        cx.notify();
    });
}

#[cfg(test)]
pub(crate) mod tests;
