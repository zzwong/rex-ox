use super::*;

/// A job whose progress and ending the test sends.
pub(crate) struct Held {
    pub(crate) progress: mpsc::UnboundedSender<Phase>,
    pub(crate) finish: oneshot::Sender<(Ended, RunningCopy)>,
}

impl Writer {
    pub(crate) fn hold_install(&mut self, offered: &str, copy: Arc<RunningCopy>, cx: &mut Context<Self>) -> Held {
        let (progress, records) = mpsc::unbounded();
        let (finish, receive) = oneshot::channel();
        let work = Work::Install { offered: offered.into(), phase: Phase::Downloading };
        self.begin(copy, Request::Update, work, Some(records), receive, cx);
        Held { progress, finish }
    }

    pub(crate) fn hold_rollback(
        &mut self,
        copy: Arc<RunningCopy>,
        cx: &mut Context<Self>,
    ) -> oneshot::Sender<(Ended, RunningCopy)> {
        let (finish, receive) = oneshot::channel();
        self.begin(copy, Request::Rollback, Work::Rollback, None, receive, cx);
        finish
    }
}

/// Lets a held job's ending reach the writer.
pub(crate) fn settle(app: &mut TestAppContext, writer: &Entity<Writer>) {
    app.run_until_parked();
    assert!(writer.read_with(app, |writer, _| writer.running().is_none()), "the job has not ended");
}

#[::core::prelude::v1::test]
fn the_installer_line_names_the_version_the_user_accepted() {
    assert_eq!(install_line("1.3.1", &Phase::Downloading), "Downloading version 1.3.1…");
    assert_eq!(install_line("1.3.1", &Phase::Received(1_572_864)), "Downloading version 1.3.1… 1.5 MiB received.");
    assert_eq!(install_line("1.3.1", &Phase::Installing), "Installing version 1.3.1…");
}

#[::core::prelude::v1::test]
fn each_ending_says_what_changed() {
    let selected = crate::updates::fixture_tarball(true, false);
    let earlier = crate::updates::fixture_tarball(false, true);
    let done = |version: &str, unchanged| Ended::Done { version: Some(version.into()), unchanged };
    let cases = [
        (Request::Update, done("1.3.1", false), &earlier, "", false),
        (Request::Update, done("1.3.1", false), &selected, "Version 1.3.1 is installed.", false),
        (Request::Update, done("1.3.0", true), &selected, "Version 1.3.0 is already installed.", false),
        (Request::Rollback, done("1.2.0", false), &earlier, "", false),
        (Request::Rollback, done("1.2.0", false), &selected, "Version 1.2.0 is installed.", false),
        (
            Request::Update,
            Ended::Refused(Some("Not enough disk space.".into())),
            &selected,
            "The update didn't finish. Not enough disk space. You can run the update command in a terminal instead.",
            false,
        ),
        (
            Request::Rollback,
            Ended::Refused(None),
            &selected,
            "Couldn't change the installed version. Nothing was switched.",
            false,
        ),
        (
            Request::Update,
            Ended::Unknown,
            &selected,
            "Couldn't confirm whether the update finished. Reopen About Rex Ox to check. Don't try the install again yet.",
            true,
        ),
    ];
    for (request, ended, after, line, refresh) in cases {
        assert_eq!(result_line(request, &ended, after), (line.to_owned(), refresh), "{request:?} {ended:?}");
    }
}

#[::core::prelude::v1::test]
fn an_install_that_ends_unattended_tells_a_workspace() {
    let done = |unchanged| Ended::Done { version: Some("1.3.1".into()), unchanged };
    assert_eq!(unattended_line(&done(false)), "Version 1.3.1 is installed. Open About Rex Ox to restart.");
    assert_eq!(unattended_line(&done(true)), "Version 1.3.1 is already installed.");
    assert_eq!(unattended_line(&Ended::Refused(None)), "The update didn't finish. Open About Rex Ox for details.");
}

#[::core::prelude::v1::test]
fn a_lost_worker_cannot_finish_or_advance_the_next_job() {
    let mut app = TestAppContext::single();
    let writer = app.update(writer);
    let copy = Arc::new(crate::updates::fixture_tarball(true, false));
    let first = writer.update(&mut app, |writer, cx| writer.hold_install("1.3.1", copy.clone(), cx));
    drop(first);
    settle(&mut app, &writer);
    writer.update(&mut app, |writer, cx| {
        assert!(writer.finished().unwrap().refresh_required);
        let _second = writer.hold_install("1.3.2", copy.clone(), cx);
        writer.report(1, Phase::Installing, cx);
        writer.finish(1, Request::Update, Ended::Unknown, (*copy).clone(), cx);
        assert_eq!(writer.running().unwrap().message(), "Downloading version 1.3.2…");
    });
}
