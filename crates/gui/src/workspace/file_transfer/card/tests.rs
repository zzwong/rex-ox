use super::super::tests::label;
use super::*;

fn start_card_job(transfers: &mut Transfers, direction: Direction, rt: &tokio::runtime::Runtime) -> u64 {
    let id = transfers.next();
    let seen = Progress { phase: Phase::Preparing, done: 0, total: 0 };
    let (_, progress) = watch::channel(seen);
    let commit = Arc::new(TransferCommit::default());
    transfers.job = Some(Job {
        id,
        connection: 7,
        label: label(direction),
        state: State::Running {
            progress,
            seen,
            commit: commit.clone(),
            settling: false,
            stopping: None,
            task: TransferTask::new(rt.spawn(std::future::pending()), commit),
        },
    });
    id
}

#[::core::prelude::v1::test]
fn quick_hide_cancel_keeps_the_window_and_transfer() {
    use crate::workspace::{Command, tests::with_test_clipboard_workspace, workspace_windows};

    with_test_clipboard_workspace(module_path!(), "quick_hide_cancel_keeps_the_window_and_transfer", |main, app| {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        app.update(|cx| {
            crate::quick_terminal::install(rt.handle(), "unix:///fixture/no-server.sock".into(), cx);
            main.update(cx, |ws, w, cx| ws.command_in(Command::ToggleQuickTerminal, w, cx)).unwrap();
        });
        let quick = app.update(|cx| workspace_windows(cx).into_iter().find(|h| *h != main).unwrap());
        app.update(|cx| {
            quick
                .update(cx, |ws, w, _| {
                    start_card_job(&mut ws.file_transfer, Direction::Upload, &rt);
                    w.activate_window();
                })
                .unwrap()
        });
        app.run_until_parked();
        for _ in 0..2 {
            app.update(|cx| quick.update(cx, |ws, w, cx| ws.command_in(Command::ToggleQuickTerminal, w, cx)).unwrap());
            app.update(|cx| {
                quick
                    .update(cx, |ws, w, cx| {
                        assert!(ws.palette.is_some());
                        ws.palette_accept(w, cx);
                        ws.run_pending(w, cx);
                        assert!(ws.palette.is_none());
                        assert_eq!(ws.file_transfer.running(), Some(Direction::Upload));
                    })
                    .unwrap()
            });
        }
    });
}

#[::core::prelude::v1::test]
fn the_download_card_uses_only_the_exact_published_path() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let mut transfers = Transfers::default();
    let now = Instant::now();
    let non_utf8 = Path::new("/data").join(OsStr::from_bytes(b"inbox\xff")).join("tree");
    for (path, skipped_links) in [
        (PathBuf::from("/data/inbox/report.txt"), 0),
        (PathBuf::from("/data/inbox/project"), 0),
        (PathBuf::from("/data/inbox/app (2)"), 0),
        (non_utf8, 1),
    ] {
        let id = start_card_job(&mut transfers, Direction::Download, &rt);
        let job = transfers.job.as_mut().unwrap();
        job.end(Outcome::Downloaded { path: path.clone(), skipped_links }, false, now);
        assert_eq!(job.download_actions(now, true), [DownloadAction::Reveal, DownloadAction::Copy]);
        assert_eq!(job.download_actions(now, false), [DownloadAction::Copy]);
        assert_eq!(transfers.download_path(id, now), Some(path.as_path()));
        let text = transfers.download_path_text(id, now).unwrap();
        if skipped_links > 0 {
            assert_eq!(text, "/data/inbox\u{fffd}/tree");
        } else {
            assert_eq!(text, path.to_str().unwrap());
        }
    }
}

#[::core::prelude::v1::test]
fn other_transfer_cards_do_not_offer_download_actions() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let mut transfers = Transfers::default();
    let now = Instant::now();
    for (direction, outcome) in [
        (Direction::Upload, Outcome::Uploaded("/home/u/src/app".into())),
        (Direction::Download, Outcome::Cancelled),
        (Direction::Download, Outcome::Disconnected),
        (Direction::Download, Outcome::Unknown),
        (Direction::Download, Outcome::Failed("No space.".into())),
    ] {
        let id = start_card_job(&mut transfers, direction, &rt);
        assert!(transfers.job.as_ref().unwrap().download_actions(now, true).is_empty());
        assert_eq!(transfers.download_path(id, now), None);
        assert_eq!(transfers.download_path_text(id, now), None);
        transfers.job.as_mut().unwrap().end(outcome, false, now);
        assert!(transfers.job.as_ref().unwrap().download_actions(now, true).is_empty());
        assert_eq!(transfers.download_path(id, now), None);
        assert_eq!(transfers.download_path_text(id, now), None);
    }
}

#[::core::prelude::v1::test]
fn a_stale_download_card_cannot_reveal_or_copy_a_path() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let mut transfers = Transfers::default();
    let now = Instant::now();
    let outcome = Outcome::Downloaded { path: "/data/inbox/project".into(), skipped_links: 0 };
    let id = start_card_job(&mut transfers, Direction::Download, &rt);
    transfers.job.as_mut().unwrap().end(outcome.clone(), false, now);
    assert_eq!(transfers.download_path(id, now + ENDED), None);
    assert_eq!(transfers.download_path_text(id, now + ENDED), None);

    transfers.job = None;
    assert_eq!(transfers.download_path(id, now), None);
    assert_eq!(transfers.download_path_text(id, now), None);

    let new_id = start_card_job(&mut transfers, Direction::Download, &rt);
    transfers.job.as_mut().unwrap().end(outcome, false, now);
    assert_eq!(transfers.download_path(id, now), None);
    assert_eq!(transfers.download_path_text(id, now), None);
    assert_eq!(transfers.download_path(new_id, now), Some(Path::new("/data/inbox/project")));
}

fn copy_download_path_while_reading(name: &str, stale: bool) {
    crate::workspace::with_pending_clipboard_read(module_path!(), name, move |handle, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let path = "/data/inbox/report (2).txt";
        handle
            .update(cx, |ws, _, cx| {
                let id = start_card_job(&mut ws.file_transfer, Direction::Download, &rt);
                ws.file_transfer.job.as_mut().unwrap().end(
                    Outcome::Downloaded { path: path.into(), skipped_links: 0 },
                    false,
                    Instant::now(),
                );
                ws.copy_download_path(if stale { id - 1 } else { id }, cx);
                if stale {
                    assert!(ws.toast.is_none());
                    None
                } else {
                    assert!(ws.toast.as_ref().unwrap().copied);
                    Some(path.into())
                }
            })
            .unwrap()
    });
}

#[::core::prelude::v1::test]
fn clipboard_download_path_wins_over_a_terminal_copy() {
    copy_download_path_while_reading("clipboard_download_path_wins_over_a_terminal_copy", false);
}

#[::core::prelude::v1::test]
fn clipboard_stale_download_card_does_not_supersede_a_terminal_copy() {
    copy_download_path_while_reading("clipboard_stale_download_card_does_not_supersede_a_terminal_copy", true);
}

#[::core::prelude::v1::test]
fn download_actions_confirm_copy_and_report_a_failed_reveal() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "download_actions_confirm_copy_and_report_a_failed_reveal",
        |handle, app| {
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let path = "/data/inbox/report (2).txt";
            app.update(|cx| {
                handle
                    .update(cx, |ws, _, cx| {
                        let id = start_card_job(&mut ws.file_transfer, Direction::Download, &rt);
                        ws.file_transfer.job.as_mut().unwrap().end(
                            Outcome::Downloaded { path: path.into(), skipped_links: 0 },
                            false,
                            Instant::now(),
                        );
                        ws.copy_download_path(id, cx);
                        let toast = ws.toast.take().unwrap();
                        assert!(toast.copied);
                        assert_eq!(toast.text.as_ref(), "Copied");
                        ws.reveal_download(id, cx, |_, target| {
                            assert_eq!(target, Path::new(path));
                            std::future::ready(false)
                        });
                    })
                    .unwrap();
                assert_eq!(cx.read_from_clipboard().unwrap().text().as_deref(), Some(path));
            });
            app.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |ws, _, _| {
                        let toast = ws.toast.as_ref().unwrap();
                        assert!(toast.danger);
                        assert_eq!(toast.text.as_ref(), "Couldn't open the folder. Use Copy Path instead.");
                    })
                    .unwrap();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn dismiss_notice_only_closes_the_current_finished_transfer_after_toasts() {
    use crate::workspace::{Command, tests::with_test_workspace};
    let name = "dismiss_notice_only_closes_the_current_finished_transfer_after_toasts";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        handle
            .update(app, |ws, _, cx| {
                let old = start_card_job(&mut ws.file_transfer, Direction::Upload, &rt);
                ws.command(Command::DismissNotice, cx);
                assert_eq!(ws.file_transfer.running(), Some(Direction::Upload));
                ws.file_transfer.job.as_mut().unwrap().end(Outcome::Cancelled, false, Instant::now());
                start_card_job(&mut ws.file_transfer, Direction::Download, &rt);
                ws.file_transfer.job.as_mut().unwrap().end(Outcome::Failed("private".into()), false, Instant::now());
                ws.dismiss_transfer_card(old, cx);
                ws.toast("private", true);
                ws.command(Command::DismissNotice, cx);
                assert!(ws.toast.is_none());
                assert!(ws.file_transfer.job.is_some());
                ws.command(Command::DismissNotice, cx);
                assert!(ws.file_transfer.job.is_none());
            })
            .unwrap();
    });
}
