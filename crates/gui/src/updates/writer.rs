//! The one install or version change this process runs at a time.
//!
//! The job belongs to the app, not to About Rex Ox. Closing the window leaves
//! the helper running, and the next About shows the same job or its result.

use std::sync::Arc;

use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
};
use gpui_kit::{prelude::*, *};

use super::{
    Status,
    apply::{self, CancelInstall, Select},
    check::Offer,
    progress::{Phase, Progress},
};

type Delivery = Box<dyn FnOnce(apply::Result) + Send>;

const BUSY: &str = "Rex Ox is already changing the installed version. Wait for it to finish.";
const INSTALL_UNSTARTED: &str = "Couldn't start the install. Check for updates and try again.";
const SELECT_UNSTARTED: &str = "Couldn't change the installed version.";

struct Owner(Entity<Writer>);
impl Global for Owner {}

#[derive(Default)]
pub(crate) struct Writer {
    running: Option<Running>,
    finished: Option<Finished>,
    serial: u64,
    /// Every version change asked of the writer, started or not.
    #[cfg(test)]
    pub(crate) selections: Vec<Select>,
}

pub(crate) struct Running {
    /// The install as the job found it. While the helper holds the install's
    /// locks, reading it again would only report them.
    status: Arc<Status>,
    work: Work,
    _result: Task<()>,
    _progress: Option<Task<()>>,
}

enum Work {
    Install { version: String, progress: Option<Progress>, cancel: CancelInstall },
    Select,
}

pub(crate) struct Finished {
    /// Tells this result from the one before, for a window that showed that one.
    pub(crate) serial: u64,
    pub(crate) status: Option<Arc<Status>>,
    pub(crate) message: String,
    pub(crate) refresh_required: bool,
    /// A version change the helper did not carry out.
    pub(crate) refused_selection: bool,
}

/// What **Cancel install** can do for the running job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cancel {
    /// A version change, or an install that has started its switch: wait for the result.
    Unavailable,
    Offered,
    Requested,
}

impl Running {
    pub(crate) fn status(&self) -> &Arc<Status> {
        &self.status
    }

    pub(crate) fn installing(&self) -> bool {
        matches!(self.work, Work::Install { .. })
    }

    pub(crate) fn cancel(&self) -> Cancel {
        match &self.work {
            Work::Install { cancel, .. } if cancel.canceled() => Cancel::Requested,
            Work::Install { progress, .. } if progress.is_none_or(|progress| progress.phase < Phase::Switching) => {
                Cancel::Offered
            }
            _ => Cancel::Unavailable,
        }
    }

    pub(crate) fn message(&self) -> String {
        match &self.work {
            Work::Select => "Changing the installed version…".into(),
            Work::Install { cancel, .. } if cancel.canceled() => "Waiting for the install to stop or finish…".into(),
            Work::Install { version, progress, .. } => install_line(version, *progress),
        }
    }
}

fn install_line(version: &str, progress: Option<Progress>) -> String {
    // The helper verifies the release again before it sends its first record.
    let Some(progress) = progress else { return format!("Preparing to download version {version}…") };
    match progress.phase {
        Phase::Downloading => match progress.megabytes() {
            (done, Some(total)) => format!("Downloading version {version}… {done} of {total} MB"),
            (done, None) => format!("Downloading version {version}… {done} MB"),
        },
        Phase::Verifying => format!("Verifying version {version}…"),
        Phase::Switching => format!("Installing version {version}…"),
    }
}

/// Runs one install or selection on its own thread. An install waits on the
/// helper for as long as its download makes progress, which must not hold
/// one of GPUI's few background executor threads.
fn spawn_writer(run: impl FnOnce(Delivery) + Send + 'static) -> std::io::Result<oneshot::Receiver<apply::Result>> {
    #[cfg(test)]
    if REFUSE_WRITER.get() {
        return Err(std::io::ErrorKind::OutOfMemory.into());
    }
    let (send, receive) = oneshot::channel();
    std::thread::Builder::new().name("rex-update-writer".into()).spawn(move || {
        run(Box::new(move |result| {
            let _ = send.send(result);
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
    // Nothing would show the result of an install that outlived the app, and
    // the next launch would open a version the user never agreed to restart
    // into. The helper ignores this once the switch is in its journal.
    let quitting = writer.downgrade();
    cx.on_app_quit(move |cx| {
        if let Some(writer) = quitting.upgrade() {
            writer.read(cx).request_cancel();
        }
        std::future::ready(())
    })
    .detach();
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

    /// Installs `offer`, which is for `version`. `Err` is the line to show
    /// when nothing started.
    pub(crate) fn install(
        &mut self,
        offer: Offer,
        version: String,
        status: Arc<Status>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let cancel = CancelInstall::new().map_err(|_| INSTALL_UNSTARTED)?;
        let helper_cancel = cancel.clone();
        // The helper thread only queues records; a task applies them between frames.
        let (progress, records) = mpsc::unbounded();
        let work = Work::Install { version, progress: None, cancel };
        self.start(status, work, Some(records), apply::Result::lost, INSTALL_UNSTARTED, cx, move |deliver| {
            apply::apply(offer, helper_cancel, move |record| drop(progress.unbounded_send(record)), deliver)
        })
    }

    /// Keeps, leaves or finishes the selected version. `Err` is the line to
    /// show when nothing started.
    pub(crate) fn select(
        &mut self,
        status: Arc<Status>,
        selection: Select,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        #[cfg(test)]
        self.selections.push(selection);
        let expected = status.clone();
        self.start(status, Work::Select, None, apply::Result::lost_selection, SELECT_UNSTARTED, cx, move |deliver| {
            apply::select(expected, selection, deliver)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn start(
        &mut self,
        status: Arc<Status>,
        work: Work,
        records: Option<mpsc::UnboundedReceiver<Progress>>,
        lost: fn() -> apply::Result,
        unstarted: &'static str,
        cx: &mut Context<Self>,
        run: impl FnOnce(Delivery) + Send + 'static,
    ) -> Result<(), &'static str> {
        if self.running.is_some() {
            return Err(BUSY);
        }
        // Nothing ran, so the install is as the last status showed it.
        let receive = spawn_writer(run).map_err(|_| unstarted)?;
        let result = cx.spawn(async move |this, cx| {
            // A writer that panicked may already have changed the install.
            let result = receive.await.unwrap_or_else(|_| lost());
            let _ = this.update(cx, |writer, cx| writer.finish(result, lost, cx));
        });
        let progress = records.map(|mut records| {
            cx.spawn(async move |this, cx| {
                while let Some(record) = records.next().await {
                    if this.update(cx, |writer, cx| writer.report(record, cx)).is_err() {
                        return;
                    }
                }
            })
        });
        self.finished = None;
        self.running = Some(Running { status, work, _result: result, _progress: progress });
        // The update notice steps aside while an install runs.
        cx.refresh_windows();
        cx.notify();
        Ok(())
    }

    fn report(&mut self, record: Progress, cx: &mut Context<Self>) {
        if let Some(Running { work: Work::Install { progress, .. }, .. }) = &mut self.running {
            *progress = Some(record);
            cx.notify();
        }
    }

    fn finish(&mut self, result: apply::Result, lost: fn() -> apply::Result, cx: &mut Context<Self>) {
        let Some(job) = self.running.take() else { return };
        // A result the helper stopped waiting for must not be shown as the install's state.
        let mut published = None;
        let acknowledged = result.publish(|result| published = Some(result));
        let result = published.filter(|_| acknowledged).unwrap_or_else(lost);
        let changed = result.status.is_some();
        let mut refused_selection = false;
        match &job.work {
            Work::Install { version, cancel, .. } => {
                if changed {
                    super::notice::settled(Some(version), cx);
                }
                if !crate::about::is_open(cx)
                    && let Some(text) = unattended_line(version, Ended::of(&result, cancel.canceled()))
                {
                    cx.defer(move |cx| tell_a_workspace(text, !changed, cx));
                }
            }
            // Keeping the version, leaving it or finishing it answers the reminder.
            Work::Select if changed => super::notice::settled(None, cx),
            Work::Select => refused_selection = true,
        }
        cx.refresh_windows();
        self.serial += 1;
        self.finished = Some(Finished {
            serial: self.serial,
            status: result.status.map(Arc::new),
            message: result.message,
            refresh_required: result.refresh_required,
            refused_selection,
        });
        cx.notify();
    }

    /// Asks the running install to stop. It stops only before its switch.
    pub(crate) fn cancel_install(&mut self, cx: &mut Context<Self>) {
        if self.running.as_ref().is_some_and(|job| job.cancel() == Cancel::Offered) {
            self.request_cancel();
            cx.notify();
        }
    }

    fn request_cancel(&self) {
        if let Some(Running { work: Work::Install { cancel, .. }, .. }) = &self.running {
            cancel.cancel();
        }
    }
}

/// How an install ended, for a workspace to say with About Rex Ox closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    Installed,
    /// The helper refused before it wrote anything.
    Unstarted,
    /// No usable answer: the version may or may not be installed.
    Unknown,
    /// The user's own cancel, which needs no notification.
    Canceled,
    /// Refused with a reason the next About shows.
    Refused,
}

impl Ended {
    fn of(result: &apply::Result, canceled: bool) -> Self {
        if result.status.is_some() {
            // A cancel that arrived after the switch still installed the version.
            Self::Installed
        } else if result.changed {
            Self::Unstarted
        } else if result.refresh_required {
            Self::Unknown
        } else if canceled {
            Self::Canceled
        } else {
            Self::Refused
        }
    }
}

/// What a workspace says when an install ends with About Rex Ox closed. Each
/// line matches what the next About shows: a result that asks for a fresh
/// read is dropped there, so only `Refused` promises details.
fn unattended_line(version: &str, ended: Ended) -> Option<String> {
    let about = crate::ABOUT_REX_OX;
    match ended {
        Ended::Installed => Some(format!("Version {version} is installed. Open {about} to restart.")),
        Ended::Unstarted => {
            Some(format!("The update to version {version} didn't start. Open {about} and check again."))
        }
        Ended::Unknown => {
            Some(format!("Couldn't tell whether the update to version {version} finished. Open {about} to check."))
        }
        Ended::Canceled => None,
        Ended::Refused => Some(format!("The update to version {version} didn't finish. Open {about} for details.")),
    }
}

fn tell_a_workspace(text: String, danger: bool, cx: &mut App) {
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
pub(crate) mod tests {
    use super::*;
    use crate::updates::{fixture_restart_status, fixture_status};

    /// A job whose writer waits for the test to send its progress and result.
    pub(crate) struct Held {
        pub(crate) progress: mpsc::UnboundedSender<Progress>,
        pub(crate) finish: std::sync::mpsc::Sender<apply::Result>,
    }

    impl Writer {
        /// Starts an install of `version` that `Held` drives in place of the helper.
        pub(crate) fn hold_install(
            &mut self,
            version: &str,
            status: Arc<Status>,
            cx: &mut Context<Self>,
        ) -> Result<Held, &'static str> {
            let (progress, records) = mpsc::unbounded();
            let (finish, finished) = std::sync::mpsc::channel();
            let work = Work::Install { version: version.into(), progress: None, cancel: CancelInstall::new().unwrap() };
            self.start(status, work, Some(records), apply::Result::lost, INSTALL_UNSTARTED, cx, move |deliver| {
                if let Ok(result) = finished.recv() {
                    deliver(result);
                }
            })?;
            Ok(Held { progress, finish })
        }

        pub(crate) fn hold_selection(
            &mut self,
            status: Arc<Status>,
            cx: &mut Context<Self>,
        ) -> Result<std::sync::mpsc::Sender<apply::Result>, &'static str> {
            let (finish, finished) = std::sync::mpsc::channel();
            self.start(
                status,
                Work::Select,
                None,
                apply::Result::lost_selection,
                SELECT_UNSTARTED,
                cx,
                move |deliver| {
                    if let Ok(result) = finished.recv() {
                        deliver(result);
                    }
                },
            )?;
            Ok(finish)
        }

        pub(crate) fn cancel_requested(&self) -> bool {
            self.running.as_ref().is_some_and(|job| job.cancel() == Cancel::Requested)
        }
    }

    /// Runs the app until the writer thread's result has been applied.
    pub(crate) fn settle(app: &mut TestAppContext, writer: &Entity<Writer>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while writer.read_with(app, |writer, _| writer.running.is_some()) {
            assert!(std::time::Instant::now() < deadline, "the writer never delivered its result");
            app.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.run_until_parked();
    }

    fn at(phase: Phase, done: u64, total: Option<u64>) -> Option<Progress> {
        Some(Progress { phase, done, total })
    }

    #[::core::prelude::v1::test]
    fn writers_run_on_their_own_thread_and_can_end_without_a_result() {
        let (name, ran) = std::sync::mpsc::channel();
        let receive = spawn_writer(move |deliver| {
            let _ = name.send(std::thread::current().name().map(str::to_owned));
            deliver(apply::Result::lost());
        })
        .unwrap();
        assert_eq!(ran.recv().unwrap().as_deref(), Some("rex-update-writer"));
        assert!(futures::executor::block_on(receive).is_ok());
        let dropped = spawn_writer(drop).unwrap();
        assert!(futures::executor::block_on(dropped).is_err());
        let panicked = spawn_writer(|_| panic!("synthetic writer failure")).unwrap();
        assert!(futures::executor::block_on(panicked).is_err());
    }

    #[::core::prelude::v1::test]
    fn each_install_phase_has_its_own_line() {
        assert_eq!(install_line("1.2.5", None), "Preparing to download version 1.2.5…");
        assert_eq!(
            install_line("1.2.5", at(Phase::Downloading, 2_600_000, Some(48_200_000))),
            "Downloading version 1.2.5… 3 of 48 MB"
        );
        assert_eq!(install_line("1.2.5", at(Phase::Downloading, 2_600_000, None)), "Downloading version 1.2.5… 3 MB");
        assert_eq!(
            install_line("1.2.5", at(Phase::Verifying, 48_200_000, Some(48_200_000))),
            "Verifying version 1.2.5…"
        );
        assert_eq!(install_line("1.2.5", at(Phase::Switching, 0, None)), "Installing version 1.2.5…");
    }

    #[::core::prelude::v1::test]
    fn an_unattended_install_tells_the_workspace_how_it_ended() {
        let refused = |reply| apply::Result::fixture_refusal(reply);
        let installed = || apply::Result::fixture_installed(fixture_restart_status());
        for (result, canceled, ended, line) in [
            (installed(), false, Ended::Installed, Some("Version 1.2.5 is installed. Open About Rex Ox to restart.")),
            // A cancel that arrived after the switch still installed the version.
            (installed(), true, Ended::Installed, Some("Version 1.2.5 is installed. Open About Rex Ox to restart.")),
            (
                refused(r#"{"kind": "changed"}"#),
                false,
                Ended::Unstarted,
                Some("The update to version 1.2.5 didn't start. Open About Rex Ox and check again."),
            ),
            (
                refused(r#"{"kind": "unknown"}"#),
                false,
                Ended::Unknown,
                Some("Couldn't tell whether the update to version 1.2.5 finished. Open About Rex Ox to check."),
            ),
            // A lost answer after a cancel still leaves the outcome unknown.
            (
                apply::Result::lost(),
                true,
                Ended::Unknown,
                Some("Couldn't tell whether the update to version 1.2.5 finished. Open About Rex Ox to check."),
            ),
            (refused(r#"{"kind": "canceled"}"#), true, Ended::Canceled, None),
            (
                refused(r#"{"kind": "insufficient_space"}"#),
                false,
                Ended::Refused,
                Some("The update to version 1.2.5 didn't finish. Open About Rex Ox for details."),
            ),
        ] {
            assert_eq!(Ended::of(&result, canceled), ended);
            assert_eq!(unattended_line("1.2.5", ended).as_deref(), line);
        }
    }

    #[::core::prelude::v1::test]
    fn only_a_refusal_with_a_reason_waits_for_the_next_about() {
        // The notification promises details only for a result the next About
        // still shows. One that asks for a fresh read is dropped there.
        for (reply, ended) in [
            (r#"{"kind": "insufficient_space"}"#, Ended::Refused),
            (r#"{"kind": "changed"}"#, Ended::Unstarted),
            (r#"{"kind": "unknown"}"#, Ended::Unknown),
        ] {
            let app = &mut TestAppContext::single();
            let writer = app.update(writer);
            let held =
                writer.update(app, |writer, cx| writer.hold_install("1.2.5", Arc::new(fixture_status()), cx)).unwrap();
            assert_eq!(Ended::of(&apply::Result::fixture_refusal(reply), false), ended);
            held.finish.send(apply::Result::fixture_refusal(reply)).unwrap();
            settle(app, &writer);
            let kept = writer.update(app, |writer, _| writer.result_for_new_window().is_some());
            assert_eq!(kept, ended == Ended::Refused, "{reply}");
        }
    }

    #[::core::prelude::v1::test]
    fn an_answer_the_helper_stopped_waiting_for_is_an_unknown_outcome() {
        let app = &mut TestAppContext::single();
        let writer = app.update(writer);
        let held =
            writer.update(app, |writer, cx| writer.hold_install("1.2.5", Arc::new(fixture_status()), cx)).unwrap();
        held.finish.send(apply::Result::fixture_unacknowledged(fixture_restart_status())).unwrap();
        settle(app, &writer);
        writer.read_with(app, |writer, _| {
            let finished = writer.finished().unwrap();
            assert!(finished.status.is_none(), "the unacknowledged status must not be shown");
            assert_eq!(finished.message, apply::Result::lost().message);
            assert!(finished.refresh_required);
        });
    }

    #[::core::prelude::v1::test]
    fn a_refused_version_change_is_marked_for_about() {
        let app = &mut TestAppContext::single();
        let writer = app.update(writer);
        let status = Arc::new(fixture_status());
        let refused =
            |app: &mut TestAppContext| writer.read_with(app, |writer, _| writer.finished().unwrap().refused_selection);
        let finish = writer.update(app, |writer, cx| writer.hold_selection(status.clone(), cx)).unwrap();
        finish.send(apply::Result::lost_selection()).unwrap();
        settle(app, &writer);
        assert!(refused(app));
        let finish = writer.update(app, |writer, cx| writer.hold_selection(status.clone(), cx)).unwrap();
        finish.send(apply::Result::fixture_selected(Select::Keep, &status, fixture_status())).unwrap();
        settle(app, &writer);
        assert!(!refused(app), "a version change that happened was not refused");
        let held = writer.update(app, |writer, cx| writer.hold_install("1.2.5", status, cx)).unwrap();
        held.finish.send(apply::Result::fixture_refusal(r#"{"kind": "failed"}"#)).unwrap();
        settle(app, &writer);
        assert!(!refused(app), "a refused install is not a version change");
    }

    #[::core::prelude::v1::test]
    fn cancel_is_offered_until_the_switch_and_only_for_an_install() {
        let app = &mut TestAppContext::single();
        let writer = app.update(writer);
        let status = Arc::new(fixture_status());
        let held = writer.update(app, |writer, cx| writer.hold_install("1.2.5", status.clone(), cx)).unwrap();
        let state = |app: &mut TestAppContext| {
            app.run_until_parked();
            writer.read_with(app, |writer, _| {
                let job = writer.running().unwrap();
                (job.cancel(), job.message())
            })
        };
        assert_eq!(state(app), (Cancel::Offered, "Preparing to download version 1.2.5…".into()));
        for (phase, cancel, line) in [
            (Phase::Downloading, Cancel::Offered, "Downloading version 1.2.5… 1 of 9 MB"),
            (Phase::Verifying, Cancel::Offered, "Verifying version 1.2.5…"),
            (Phase::Switching, Cancel::Unavailable, "Installing version 1.2.5…"),
        ] {
            held.progress.unbounded_send(Progress { phase, done: 1_000_000, total: Some(9_000_000) }).unwrap();
            assert_eq!(state(app), (cancel, line.into()), "{phase:?}");
        }
        // The switch has started: the request is not even recorded.
        writer.update(app, |writer, cx| writer.cancel_install(cx));
        assert_eq!(state(app).0, Cancel::Unavailable);
        held.finish.send(apply::Result::fixture_installed(fixture_restart_status())).unwrap();
        settle(app, &writer);

        let held = writer.update(app, |writer, cx| writer.hold_install("1.2.5", status.clone(), cx)).unwrap();
        writer.update(app, |writer, cx| writer.cancel_install(cx));
        assert_eq!(state(app), (Cancel::Requested, "Waiting for the install to stop or finish…".into()));
        held.finish.send(apply::Result::fixture_refusal(r#"{"kind": "canceled"}"#)).unwrap();
        settle(app, &writer);

        let finish = writer.update(app, |writer, cx| writer.hold_selection(status, cx)).unwrap();
        writer.update(app, |writer, cx| writer.cancel_install(cx));
        assert_eq!(state(app), (Cancel::Unavailable, "Changing the installed version…".into()));
        finish.send(apply::Result::lost_selection()).unwrap();
        settle(app, &writer);
    }

    #[::core::prelude::v1::test]
    fn one_job_runs_at_a_time_and_its_result_replaces_the_last() {
        let app = &mut TestAppContext::single();
        let writer = app.update(writer);
        assert!(app.update(super::writer) == writer, "the app has one writer");
        let status = Arc::new(fixture_status());
        let held = writer.update(app, |writer, cx| writer.hold_install("1.2.5", status.clone(), cx)).unwrap();
        writer.update(app, |writer, cx| {
            assert_eq!(writer.hold_install("1.2.6", status.clone(), cx).err(), Some(BUSY));
            assert_eq!(writer.select(status.clone(), Select::Keep, cx).err(), Some(BUSY));
            assert!(writer.running().unwrap().installing());
            assert!(Arc::ptr_eq(writer.running().unwrap().status(), &status));
        });
        held.finish.send(apply::Result::fixture_refusal(r#"{"kind": "insufficient_space"}"#)).unwrap();
        settle(app, &writer);
        let first = writer.read_with(app, |writer, _| {
            let finished = writer.finished().unwrap();
            assert!(finished.message.starts_with("Not enough disk space"));
            assert!(finished.status.is_none() && !finished.refresh_required);
            finished.serial
        });

        let held = writer.update(app, |writer, cx| writer.hold_install("1.2.5", status.clone(), cx)).unwrap();
        assert!(writer.read_with(app, |writer, _| writer.finished().is_none()), "a new job clears the last result");
        held.finish.send(apply::Result::fixture_installed(fixture_restart_status())).unwrap();
        settle(app, &writer);
        writer.read_with(app, |writer, _| {
            let finished = writer.finished().unwrap();
            assert!(finished.serial > first);
            assert!(finished.status.as_ref().is_some_and(|status| status.needs_restart()));
            assert_eq!(finished.message, "");
        });
    }

    #[::core::prelude::v1::test]
    fn a_writer_that_never_starts_or_never_answers() {
        let app = &mut TestAppContext::single();
        let writer = app.update(writer);
        let status = Arc::new(fixture_status());
        REFUSE_WRITER.set(true);
        writer.update(app, |writer, cx| {
            assert_eq!(writer.hold_install("1.2.5", status.clone(), cx).err(), Some(INSTALL_UNSTARTED));
            assert_eq!(writer.select(status.clone(), Select::Keep, cx).err(), Some(SELECT_UNSTARTED));
            assert!(writer.running().is_none() && writer.finished().is_none());
        });
        REFUSE_WRITER.set(false);
        // A writer that goes away without a result may have changed the install.
        let held = writer.update(app, |writer, cx| writer.hold_install("1.2.5", status.clone(), cx)).unwrap();
        drop(held);
        settle(app, &writer);
        writer.read_with(app, |writer, _| {
            let finished = writer.finished().unwrap();
            assert_eq!(finished.message, apply::Result::lost().message);
            assert!(finished.refresh_required);
        });
        let finish = writer.update(app, |writer, cx| writer.hold_selection(status, cx)).unwrap();
        drop(finish);
        settle(app, &writer);
        writer.read_with(app, |writer, _| {
            assert_eq!(writer.finished().unwrap().message, apply::Result::lost_selection().message);
        });
    }

    #[::core::prelude::v1::test]
    fn a_new_window_does_not_show_a_result_that_only_asked_to_reopen() {
        let app = &mut TestAppContext::single();
        let writer = app.update(writer);
        let status = Arc::new(fixture_status());
        let held = writer.update(app, |writer, cx| writer.hold_install("1.2.5", status.clone(), cx)).unwrap();
        held.finish.send(apply::Result::fixture_refusal(r#"{"kind": "download_failed"}"#)).unwrap();
        settle(app, &writer);
        writer.update(app, |writer, cx| {
            assert!(
                writer
                    .result_for_new_window()
                    .is_some_and(|finished| finished.message.starts_with("Couldn't download"))
            );
            writer.forget_result(cx);
            assert!(writer.finished().is_none());
        });
        let held = writer.update(app, |writer, cx| writer.hold_install("1.2.5", status, cx)).unwrap();
        held.finish.send(apply::Result::fixture_refusal(r#"{"kind": "unknown"}"#)).unwrap();
        settle(app, &writer);
        writer.update(app, |writer, _| {
            assert!(writer.finished().is_some_and(|finished| finished.refresh_required));
            assert!(writer.result_for_new_window().is_none());
            assert!(writer.finished().is_none());
        });
    }

    #[::core::prelude::v1::test]
    fn quitting_the_app_cancels_a_running_install() {
        let app = &mut TestAppContext::single();
        let writer = app.update(writer);
        let held =
            writer.update(app, |writer, cx| writer.hold_install("1.2.5", Arc::new(fixture_status()), cx)).unwrap();
        assert!(!writer.read_with(app, |writer, _| writer.cancel_requested()));
        app.quit();
        assert!(writer.read_with(app, |writer, _| writer.cancel_requested()));
        drop(held);
    }
}
