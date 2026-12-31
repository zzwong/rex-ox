use rex_core::control::API_REVISION;

use super::*;
use crate::workspace::insert_file::{
    remote_drop_tests::terminal_row,
    tests::{Fixture, next_view, with_fixture_at},
};
use gpui_kit::TestApp;

impl Workspace {
    /// The title and second line of the card on screen.
    pub(in crate::workspace) fn test_transfer_card(&mut self, cx: &mut Context<Self>) -> Option<(String, String)> {
        let theme = self.theme.clone();
        self.transfer_card(&theme, Instant::now(), &mut false, 460.0, cx)?;
        let job = self.file_transfer.shown()?;
        Some(match &job.state {
            State::Running { seen, .. } => (job.label.running(), job.label.progress(*seen)),
            State::Ended { ended, .. } => (ended.text.clone(), ended.detail.clone().unwrap_or_default()),
        })
    }

    pub(in crate::workspace) fn test_transfer_running(&self) -> bool {
        self.file_transfer.running().is_some()
    }
}

fn drop_label(items: usize) -> Label {
    Label {
        direction: Direction::Drop,
        what: if items == 1 { "sample folder".into() } else { format!("{items} items") },
        paths_to_type: items,
        host: "Lab Beta".into(),
        dir: String::new(),
        home: String::new(),
    }
}

#[::core::prelude::v1::test]
fn every_outcome_of_a_drop_has_its_words() {
    let stopped = |why: &str| Outcome::Drop(DropEnd::Stopped(why.into()));
    let typed = |skipped| Outcome::Drop(DropEnd::Typed { skipped });
    let of = |failure| Outcome::of_drop(Err(failure), 0);
    let changed = anyhow::anyhow!("notes.txt changed while it was being sent");
    for (outcome, title, detail, tone) in [
        (typed(1), "Copied sample folder to Lab Beta", "1 link or special file was left out.", Tone::Done),
        (typed(2), "Copied sample folder to Lab Beta", "2 links or special files were left out.", Tone::Done),
        (of(Failure::Refused("no room".into())), "Rex refused the drop", "No room.", Tone::Failed),
        (of(Failure::BadReply), "Drop failed", "Rex didn't answer as expected. Nothing was typed.", Tone::Failed),
        (of(Failure::PaneClosed), "Drop stopped", "The pane closed. Nothing was typed.", Tone::Failed),
        (of(Failure::Stopped), "Drop failed", "Rex stopped the copy. Nothing was typed.", Tone::Failed),
        (
            of(Failure::Local(changed)),
            "Drop failed",
            "Notes.txt changed while it was being sent. Nothing was typed.",
            Tone::Failed,
        ),
        (stopped("Fixture."), "Drop failed", "Fixture. Nothing was typed.", Tone::Failed),
        (Outcome::Disconnected, "Drop stopped", "The connection to Rex changed. Nothing was typed.", Tone::Failed),
        (Outcome::Cancelled, "Drop cancelled", "Nothing was typed.", Tone::Plain),
        (
            of(Failure::Unknown("lost".into())),
            "Drop sent, but its outcome is unknown",
            "Rex didn't confirm it and it wasn't sent again. Check the pane first.",
            Tone::Failed,
        ),
    ] {
        // Names and the server's words stay out of what a screen reader and the logs get.
        let (spoken, logged) = (outcome.accessible_message(Direction::Drop), format!("{outcome:?}"));
        let ended = drop_label(1).ended(outcome);
        assert_eq!((&*ended.text, ended.detail.as_deref(), ended.tone), (title, Some(detail), tone));
        for private in ["sample folder", "Lab Beta", "o room", "otes.txt"] {
            assert!(!spoken.contains(private) && !logged.contains(private), "{private} in {spoken:?} or {logged:?}");
        }
    }
}

#[::core::prelude::v1::test]
fn a_refusal_is_cleaned_and_cut() {
    assert_eq!(refusal("can't save in \"a\u{202e}b\"\n"), "Can't save in \"a b\" .");
    let long = refusal(&"é".repeat(400));
    assert_eq!((long.chars().count(), long.ends_with('…')), (REFUSAL_CHARS + 1, true));
}

#[::core::prelude::v1::test]
fn a_selection_over_a_limit_says_which() {
    let dir = tempfile::tempdir().unwrap();
    let large = dir.path().join("large.bin");
    std::fs::File::create(&large).unwrap().set_len(terminal_drop::LIMITS.content + 1).unwrap();
    assert_eq!(unread(&DropPlan::new(&[large]).err().unwrap()), "A drop can copy up to 1 GiB.");
    let entries = fs_transfer::Counts { entries: terminal_drop::LIMITS.entries + 1, ..Default::default() };
    let over = terminal_drop::LIMITS.check(entries, None).unwrap_err();
    assert_eq!(unread(&over.into()), "A drop can copy up to 25,000 files and folders.");
    let missing = dir.path().join("missing.txt");
    let said = unread(&DropPlan::new(std::slice::from_ref(&missing)).err().unwrap());
    assert!(said.contains("missing.txt can't be read"), "{said}");
}

fn with_pane(name: &str, test: impl FnOnce(&mut Fixture, &mut TestApp)) {
    with_fixture_at(
        module_path!(),
        name,
        API_REVISION,
        |ctl| ctl,
        |fixture, app| {
            fixture.row(app, terminal_row());
            test(fixture, app);
        },
    );
}

fn update<R>(
    fixture: &Fixture,
    app: &mut TestApp,
    change: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
) -> R {
    let result = app.update(|cx| fixture.window.update(cx, change).unwrap());
    app.run_until_parked();
    result
}

fn another_tab(ws: &mut Workspace) {
    let mut view = next_view(ws);
    view["windows"].as_array_mut().unwrap().push(json!({"window_id": "other", "layers": []}));
    view["active_window_id"] = json!("other");
    ws.on_view(view);
}

/// Lets the worker run, then the window.
fn settle(fixture: &Fixture, app: &mut TestApp) {
    for _ in 0..5 {
        fixture.rt.block_on(async { tokio::time::sleep(Duration::from_millis(10)).await });
        app.run_until_parked();
    }
}

#[::core::prelude::v1::test]
fn the_card_waits_then_follows_the_copy_and_goes_with_the_paste() {
    with_pane("the_card_waits_then_follows_the_copy_and_goes_with_the_paste", |fixture, app| {
        fixture.row(app, json!({"host": "beta"}));
        let folder = fixture.make("sample folder/");
        fixture.make("sample folder/note.txt");
        fixture.drop_paths(app, &[folder, fixture.file.clone()]);
        let request = fixture.ask_drop(app);
        app.advance_clock(QUIET - Duration::from_millis(1));
        assert_eq!(fixture.card(app), None);
        app.advance_clock(Duration::from_millis(1));
        let host = update(fixture, app, |ws, _, _| ws.pane_host_label("b2").unwrap().to_owned());
        let title = format!("Copying 2 items to {host}");
        assert_eq!(fixture.card(app), Some((title.clone(), "Preparing…".into())));
        // The copy goes on when another tab is shown.
        update(fixture, app, |ws, _, _| another_tab(ws));
        let mut streams = fixture.accept_items(app, &request);
        assert!(fixture.receive(&mut streams[0]));
        assert!(fixture.receive(&mut streams[1]));
        app.advance_clock(Duration::from_millis(100));
        assert_eq!(fixture.card(app), Some((title.clone(), "Finishing on the server…".into())));
        // Everything has gone, so a late Cancel changes nothing.
        update(fixture, app, |ws, _, cx| {
            let job = ws.file_transfer.job.as_ref().unwrap();
            assert!(job.finishing_upload());
            ws.cancel_transfer(job.id, cx);
            assert!(ws.test_transfer_running());
        });
        for stream in &mut streams {
            fixture.close_stream(stream, 1000);
        }
        fixture.wait(app, |ws| ws.file_transfer.job.is_none());
        assert_eq!(fixture.toast(app), None);
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn the_card_says_what_was_left_out() {
    with_pane("the_card_says_what_was_left_out", |fixture, app| {
        let folder = fixture.make("sample folder/");
        std::os::unix::fs::symlink("nowhere", folder.join("link")).unwrap();
        fixture.drop_paths(app, &[folder]);
        let request = fixture.ask_drop(app);
        let mut streams = fixture.accept_items(app, &request);
        assert!(fixture.receive(&mut streams[0]));
        fixture.close_stream(&mut streams[0], 1000);
        fixture.wait(app, |ws| !ws.test_transfer_running());
        let (title, detail) = fixture.card(app).unwrap();
        assert!(title.starts_with("Copied sample folder to "), "{title}");
        assert_eq!(detail, "1 link or special file was left out.");
    });
}

#[::core::prelude::v1::test]
fn a_drop_that_ends_badly_says_whether_anything_was_typed() {
    with_pane("a_drop_that_ends_badly_says_whether_anything_was_typed", |fixture, app| {
        let folder = fixture.make("sample folder/");
        for (code, title, detail) in [
            (4006, "Drop failed", "Rex stopped the copy. Nothing was typed."),
            (
                1001,
                "Drop sent, but its outcome is unknown",
                "Rex didn't confirm it and it wasn't sent again. Check the pane first.",
            ),
        ] {
            fixture.drop_paths(app, std::slice::from_ref(&folder));
            let request = fixture.ask_drop(app);
            let mut streams = fixture.accept_items(app, &request);
            assert!(fixture.receive(&mut streams[0]));
            fixture.close_stream(&mut streams[0], code);
            fixture.wait(app, |ws| !ws.test_transfer_running());
            assert_eq!(fixture.card(app), Some((title.into(), detail.into())), "{code}");
            fixture.assert_quiet();
        }
    });
}

#[::core::prelude::v1::test]
fn a_target_that_changes_while_the_files_are_read_gets_nothing() {
    with_pane("a_target_that_changes_while_the_files_are_read_gets_nothing", |fixture, app| {
        // The fixture has one blocking thread, so the files wait for it.
        let (unblock, blocked) = std::sync::mpsc::channel();
        let _guard = fixture.rt.spawn_blocking(move || blocked.recv());
        let file = fixture.file.clone();
        update(fixture, app, |ws, _, cx| {
            let pane = ws.pane_paste_target(Some("b2".into())).unwrap();
            let target = Rc::new(FileTarget::new(ws, pane, cx));
            assert!(target.is_current_drop(ws));
            ws.run_drop(target, vec![file], true, cx);
            assert!(ws.test_transfer_running());
        });
        update(fixture, app, |ws, _, _| another_tab(ws));
        unblock.send(()).unwrap();
        fixture.wait(app, |ws| ws.toast.is_some());
        assert_eq!(fixture.toast(app).as_deref(), Some(DROP_STOPPED));
        assert_eq!(fixture.card(app), None);
        assert!(!update(fixture, app, |ws, _, _| ws.test_transfer_running()));
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_cancelled_drop_never_finishes_its_last_item() {
    with_pane("a_cancelled_drop_never_finishes_its_last_item", |fixture, app| {
        let folder = fixture.make("sample folder/");
        // Too large for the socket's buffers, so it can't finish while nothing reads it.
        std::fs::File::create(folder.join("large.bin")).unwrap().set_len(16 << 20).unwrap();
        fixture.drop_paths(app, &[fixture.file.clone(), folder]);
        let request = fixture.ask_drop(app);
        let mut streams = fixture.accept_items(app, &request);
        assert!(fixture.receive(&mut streams[0]));
        app.advance_clock(QUIET);
        let (_, progress) = fixture.card(app).unwrap();
        assert!(progress.ends_with(" of 16.0 MiB. The paths are typed at the end."), "{progress}");
        update(fixture, app, |ws, _, cx| {
            assert!(matches!(ws.file_transfer.running_page(), Some(Page::Running { finishing: false, .. })));
            ws.cancel_transfer(ws.file_transfer.job.as_ref().unwrap().id, cx);
        });
        assert_eq!(fixture.card(app), Some(("Drop cancelled".into(), "Nothing was typed.".into())));
        assert!(!fixture.receive(&mut streams[1]), "the last item was completed after a cancel");
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn losing_the_connection_stops_a_drop() {
    with_pane("losing_the_connection_stops_a_drop", |fixture, app| {
        let folder = fixture.make("sample folder/");
        fixture.drop_paths(app, &[folder]);
        fixture.ask_drop(app);
        fixture.rt.block_on(futures::SinkExt::close(&mut fixture.peer)).unwrap();
        settle(fixture, app);
        app.advance_clock(Duration::from_millis(100));
        let stopped = "The connection to Rex changed. Nothing was typed.";
        assert_eq!(fixture.card(app), Some(("Drop stopped".into(), stopped.into())));
    });
}

#[::core::prelude::v1::test]
fn a_failure_card_outlasts_a_drop_that_needs_no_card() {
    with_pane("a_failure_card_outlasts_a_drop_that_needs_no_card", |fixture, app| {
        let folder = fixture.make("sample folder/");
        let small = std::slice::from_ref(&fixture.file).to_vec();
        fixture.drop_paths(app, std::slice::from_ref(&folder));
        let request = fixture.ask_drop(app);
        fixture.refuse(&request);
        fixture.wait(app, |ws| !ws.test_transfer_running());
        let failure = Some(("Rex refused the drop".to_owned(), "Fixture reason.".to_owned()));
        assert_eq!(fixture.card(app), failure);

        fixture.drop_paths(app, &small);
        let request = fixture.ask_drop(app);
        assert_eq!(fixture.card(app), failure, "while the drop shows no card");
        let mut streams = fixture.accept_items(app, &request);
        assert!(fixture.receive(&mut streams[0]));
        fixture.close_stream(&mut streams[0], 1000);
        fixture.wait(app, |ws| !ws.test_transfer_running());
        assert_eq!(fixture.card(app), failure, "after the paths were typed");

        fixture.drop_paths(app, &small);
        let request = fixture.ask_drop(app);
        fixture.refuse(&request);
        let upload = fixture.ask(app, "com.superlogical.terminal.upload_begin");
        assert_eq!(fixture.card(app), failure, "after the drop became an upload");
        fixture.refuse(&upload);

        // Closing it while a drop runs leaves the drop alone.
        fixture.drop_paths(app, &small);
        let request = fixture.ask_drop(app);
        update(fixture, app, |ws, _, _| {
            assert!(ws.file_transfer.dismiss_ended());
            assert!(ws.test_transfer_running());
            assert!(!ws.file_transfer.dismiss_ended());
        });
        assert_eq!(fixture.card(app), None);
        let mut streams = fixture.accept_items(app, &request);
        assert!(fixture.receive(&mut streams[0]));
        fixture.close_stream(&mut streams[0], 1000);
        fixture.wait(app, |ws| !ws.test_transfer_running());
        assert_eq!(fixture.card(app), None);
    });
}

#[::core::prelude::v1::test]
fn a_refused_drop_stays_quiet_and_can_be_cancelled_before_the_upload() {
    with_pane("a_refused_drop_stays_quiet_and_can_be_cancelled_before_the_upload", |fixture, app| {
        fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
        let request = fixture.ask_drop(app);
        // The fixture has one blocking thread, so the upload's look at the files waits for it.
        let (unblock, blocked) = std::sync::mpsc::channel();
        let _guard = fixture.rt.spawn_blocking(move || blocked.recv());
        fixture.refuse(&request);
        settle(fixture, app);
        app.advance_clock(QUIET);
        settle(fixture, app);
        assert_eq!(fixture.card(app), None);
        update(fixture, app, |ws, _, cx| {
            assert!(ws.test_transfer_running());
            ws.cancel_transfer(ws.file_transfer.job.as_ref().unwrap().id, cx);
        });
        unblock.send(()).unwrap();
        settle(fixture, app);
        assert_eq!(fixture.card(app), Some(("Drop cancelled".into(), "Nothing was typed.".into())));
        fixture.assert_quiet();
    });
}
