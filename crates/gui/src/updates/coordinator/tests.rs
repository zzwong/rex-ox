use super::*;
use crate::updates::listing;
use std::{env, path::Path, process::Command};

pub(in crate::updates) fn offline(run: impl FnOnce(Tarball, &Path)) {
    offline_with(&[], run)
}

pub(in crate::updates) fn offline_with(options: &[&str], run: impl FnOnce(Tarball, &Path)) {
    if let Some(script) = env::var_os("REX_TEST_INSTALLER") {
        let data = env::var_os("XDG_DATA_HOME").unwrap();
        run(Tarball::at(Path::new(&data)).unwrap(), Path::new(&script));
        return;
    }
    let status = Command::new("python3")
        .args(["-I", "-B", concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/test-install.py"), "--coordinator"])
        .arg(env::current_exe().unwrap())
        .args([std::thread::current().name().unwrap(), env::consts::ARCH])
        .args(options)
        .status()
        .unwrap();
    assert!(status.success());
}

fn terminal(script: &Path, args: &[&str]) {
    let result = Command::new("/bin/sh").arg(script).args(args).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
}

fn mixed_update(tarball: &Tarball, script: &Path) -> Tarball {
    let done = Ended::Done { version: Some("9.0.2".into()), unchanged: false };
    assert_eq!(install(tarball, "9.0.2", None, None, |_| {}), done);
    let installed = tarball.reread().unwrap();
    assert!(installed.previous);
    terminal(script, &["--tarball", "--update", "--version", "v9.0.3"]);
    installed
}

fn restored(installed: &Tarball) {
    let current = installed.reread().unwrap();
    assert_eq!(current.selected, installed.selected);
    assert!(!current.previous);
    assert_eq!(inspect(&current).unwrap().version, "9.0.2");
    assert!(!current.data.join(".rex-ox-update-v1/transaction.json").exists());
    assert_eq!(inspect(&current).unwrap().version, "9.0.2");
}

#[test]
fn app_rollback_after_terminal_update() {
    offline(|tarball, script| {
        let installed = mixed_update(&tarball, script);
        let newer = installed.reread().unwrap();
        assert_eq!(inspect(&newer).unwrap().version, "9.0.3");
        let retired = !newer.data.join(".rex-ox-update-v1/transaction.json").exists();
        assert_eq!(rollback(&newer), Ended::Done { version: Some("9.0.2".into()), unchanged: false });
        assert!(retired);
        restored(&installed);
    });
}

#[test]
fn saved_installer_rollback_before_first_inspection() {
    offline(|tarball, script| {
        let installed = mixed_update(&tarball, script);
        terminal(script, &["--rollback"]);
        restored(&installed);
    });
}

#[test]
fn automatic_install_remembers_both_offline_rollbacks_across_new_proposals() {
    offline(|base, script| {
        let suppressed = |version| {
            let journal = Journal::open(&base.data).unwrap();
            assert_eq!(journal.inspect(&base).unwrap().version, "9.0.1");
            journal.suppressed(version).unwrap()
        };
        assert!(matches!(install(&base, "9.0.2", None, None, |_| {}), Ended::Done { .. }));
        terminal(script, &["--rollback"]);
        assert!(suppressed("9.0.2"));
        assert!(!suppressed("9.0.3"));
        assert!(matches!(install(&base, "9.0.3", None, None, |_| {}), Ended::Done { .. }));
        assert!(matches!(rollback(&base.reread().unwrap()), Ended::Done { .. }));
        assert!(suppressed("9.0.3"));
        assert!(suppressed("9.0.2"));
        assert!(!suppressed("9.0.4"));
    });
}

fn assert_rollback_suppression(base: &Tarball) {
    let journal = Journal::open(&base.data).unwrap();
    assert_eq!(journal.inspect(base).unwrap().version, "9.0.1");
    assert!(journal.suppressed("9.0.2").unwrap());
    assert!(!journal.suppressed("9.0.3").unwrap());
}

#[test]
fn rollback_suppression_after_terminal_install_without_gui_proposal() {
    offline(|base, script| {
        terminal(script, &["--tarball", "--update", "--version", "v9.0.2"]);
        let installed = base.reread().unwrap();
        // An older terminal installer has no version receipt.
        let source =
            base.data.join(".rex-ox-update-v1").join(format!("source-{}.json", installed.selected.to_str().unwrap()));
        if source.exists() {
            std::fs::remove_file(source).unwrap();
        }
        assert!(matches!(rollback(&installed), Ended::Done { .. }));
        assert_rollback_suppression(&base);
    });
}

fn check_saved_rollback(base: &Tarball, script: &Path) {
    let outgoing = base.reread().unwrap().selected;
    terminal(script, &["--rollback"]);
    let dir = base.data.join(".rex-ox-update-v1");
    let marker = dir.join("rolled-back-9.0.2.json");
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), r#""9.0.2""#);
    // An older saved script performs the same selector change but leaves
    // the source receipt in place. Reconcile that state before any new vote.
    std::fs::rename(marker, dir.join(format!("source-{}.json", outgoing.to_str().unwrap()))).unwrap();
    assert_rollback_suppression(base);
}

fn veto_relaunch(base: &Tarball) -> Tarball {
    use crate::updates::{presence::Presence, writer};
    use gpui_kit::TestAppContext;
    assert!(matches!(install(base, "9.0.2", None, None, |_| {}), Ended::Done { .. }));
    let installed = base.reread().unwrap();
    assert!(installed.previous);
    let mut app = TestAppContext::single();
    let writer = app.update(|cx| {
        cx.set_global(Presence::enter(&base.data, None).unwrap());
        writer::writer(cx)
    });
    let (commit, _) = writer.update(&mut app, |_, cx| Commit::new(writer::Relaunch::Now(Default::default()), cx));
    assert!(matches!(install(&installed, "9.0.3", None, Some(commit), |_| {}), Ended::Blocked(_)));
    let record = Journal::open(&base.data).unwrap().0.read::<serde_json::Value>("transaction.json").unwrap().unwrap();
    assert_eq!(record["phase"], "Unchanged");
    assert_eq!(record["version"], "9.0.3");
    assert_eq!(record["previous"], base.selected.to_str().unwrap());
    installed
}

#[test]
fn rollback_suppression_after_veto_of_a_newer_proposal() {
    offline(|base, script| {
        veto_relaunch(&base);
        check_saved_rollback(&base, script);
    });
}

#[test]
fn conflicting_retired_source_keeps_the_veto_unresolved() {
    offline(|base, script| {
        let installed = veto_relaunch(&base);
        let name = installed.selected.to_str().unwrap();
        let source = format!("source-{name}.json");
        Journal::open(&base.data).unwrap().0.save(&source, &"9.0.4").unwrap();
        terminal(script, &["--rollback"]);
        let restored = installed.reread().unwrap();
        assert_eq!(restored.selected, base.selected);
        assert!(inspect(&restored).is_err());
        let journal = Journal::open(&base.data).unwrap();
        assert!(journal.0.path().join("transaction.json").exists());
        assert!(!journal.suppressed("9.0.4").unwrap());
    });
}

#[test]
fn older_rollback_requires_consistent_evidence_for_the_retired_source() {
    offline(|base, script| {
        let installed = veto_relaunch(&base);
        terminal(script, &["--rollback"]);
        let journal = Journal::open(&base.data).unwrap();
        let dir = journal.0.path();
        let name = installed.selected.to_str().unwrap();
        let source = format!("source-{name}.json");
        // The 1.4.0 rollback switches back without publishing a version marker.
        std::fs::remove_file(dir.join("rolled-back-9.0.2.json")).unwrap();
        journal.0.save(&source, &"9.0.4").unwrap();
        assert!(journal.inspect(&base).is_err());
        assert!(!journal.suppressed("9.0.4").unwrap());
        std::fs::remove_file(dir.join(&source)).unwrap();
        assert!(journal.inspect(&base).is_err());
        journal.0.save(&source, &"9.0.2").unwrap();
        std::fs::remove_file(dir.join(format!("verified-{name}.json"))).unwrap();
        assert!(journal.inspect(&base).is_err());
        assert!(dir.join("transaction.json").exists());
    });
}

#[test]
fn missing_terminal_rollback_evidence_blocks_automatic_reinstallation_without_a_proposal() {
    offline(|base, script| {
        terminal(script, &["--tarball", "--update", "--version", "v9.0.2"]);
        let installed = base.reread().unwrap();
        let dir = base.data.join(".rex-ox-update-v1");
        for prefix in ["verified", "source"] {
            std::fs::remove_file(dir.join(format!("{prefix}-{}.json", installed.selected.to_str().unwrap()))).unwrap();
        }
        terminal(script, &["--rollback"]);
        assert_eq!(base.reread().unwrap().selected, base.selected);
        assert!(inspect(&base).is_err());
        terminal(script, &["--tarball", "--update", "--version", "v9.0.3"]);
        assert_eq!(inspect(&base.reread().unwrap()).unwrap().version, "9.0.3");
    });
}

#[test]
fn veto_then_terminal_update_and_offline_rollback_allows_a_newer_install() {
    offline(|base, script| {
        let installed = veto_relaunch(&base);
        terminal(script, &["--tarball", "--update", "--version", "v9.0.3"]);
        let outgoing = installed.reread().unwrap().selected;
        terminal(script, &["--rollback"]);
        let current = installed.reread().unwrap();
        {
            let journal = Journal::open(&current.data).unwrap();
            let record = journal.0.read::<serde_json::Value>("transaction.json").unwrap().unwrap();
            let name = format!("rollback-{}.json", outgoing.to_str().unwrap());
            let evidence = journal.0.read::<serde_json::Value>(&name).unwrap().unwrap();
            assert!(journal.suppressed("9.0.3").unwrap());
            for (field, wrong) in [
                ("base", "release.aaaaaaaa".into()),
                ("identity", "b".repeat(64)),
                ("previous", "release.cccccccc".into()),
                ("version", "9.0.4".into()),
            ] {
                let mut conflict = evidence.clone();
                conflict[field] = wrong.into();
                journal.0.save(&name, &conflict).unwrap();
                assert!(journal.inspect(&current).is_err(), "accepted mismatched {field}");
            }
            journal.0.save(&name, &evidence).unwrap();
            let mut unresolved = record.clone();
            unresolved["phase"] = "Proposed".into();
            journal.0.save("transaction.json", &unresolved).unwrap();
            assert!(journal.inspect(&current).is_err());
            journal.0.save("transaction.json", &record).unwrap();
        }
        restored(&installed);
        assert!(matches!(install(&current, "9.0.4", None, None, |_| {}), Ended::Done { .. }));
        let journal = Journal::open(&current.data).unwrap();
        let pair = journal.inspect(&current.reread().unwrap()).unwrap();
        assert_eq!(pair.version, "9.0.4");
        assert_eq!(pair.previous.unwrap().name, installed.selected.to_str().unwrap());
        assert!(journal.suppressed("9.0.3").unwrap());
    });
}

#[test]
fn wrong_source_version_cannot_confirm_a_return_after_veto() {
    offline(|base, script| {
        let installed = veto_relaunch(&base);
        terminal(script, &["--tarball", "--update", "--version", "v9.0.3"]);
        let outgoing = installed.reread().unwrap().selected;
        let name = outgoing.to_str().unwrap();
        Journal::open(&base.data).unwrap().0.save(&format!("source-{name}.json"), &"9.0.4").unwrap();
        terminal(script, &["--rollback"]);
        let restored = installed.reread().unwrap();
        assert_eq!(restored.selected, installed.selected);
        let journal = Journal::open(&base.data).unwrap();
        assert!(journal.inspect(&restored).is_err());
        assert!(journal.0.path().join("transaction.json").exists());
        assert!(!journal.0.path().join(format!("rollback-{name}.json")).exists());
        assert!(!journal.suppressed("9.0.4").unwrap());
    });
}

#[test]
fn competing_confirmations_cannot_retire_a_veto() {
    offline(|base, script| {
        let installed = veto_relaunch(&base);
        terminal(script, &["--tarball", "--update", "--version", "v9.0.3"]);
        let outgoing = installed.reread().unwrap().selected;
        terminal(script, &["--rollback"]);
        let restored = installed.reread().unwrap();
        let journal = Journal::open(&base.data).unwrap();
        let file = format!("rollback-{}.json", outgoing.to_str().unwrap());
        let mut other = journal.0.read::<serde_json::Value>(&file).unwrap().unwrap();
        other["version"] = "9.0.4".into();
        journal.0.save("rollback-release.aaaaaaaa.json", &other).unwrap();
        journal.record_rollback("9.0.4").unwrap();
        std::fs::remove_file(journal.0.path().join("rolled-back-9.0.3.json")).unwrap();
        assert!(journal.inspect(&restored).is_err());
        journal.record_rollback("9.0.3").unwrap();
        assert!(journal.inspect(&restored).is_err());
        assert!(journal.0.path().join("transaction.json").exists());
    });
}

#[test]
fn malformed_receipt_forces_fresh_manual_preparation() {
    offline(|base, _| {
        let saved = pin(&base, "9.0.2", None).unwrap();
        let corrupt = || {
            let cache = Cache::open(&base).unwrap();
            std::fs::write(cache.0.path().join("receipt.json"), b"{").unwrap();
            let archive = format!("rex-ox-9.0.2-linux-{}.tar.gz", env::consts::ARCH);
            std::fs::write(cache.assets().unwrap().path().join(archive), b"Lab Alpha").unwrap();
        };
        corrupt();
        assert!(matches!(pin(&base, "9.0.2", Some(&saved)), Err(Ended::Refused(_))));
        assert!(pin(&base, "9.0.2", None).is_ok());
        corrupt();
        assert_eq!(
            install(&base, "9.0.2", None, None, |_| {}),
            Ended::Done { version: Some("9.0.2".into()), unchanged: false }
        );
    });
}

#[test]
fn rollback_suppression_when_switch_precedes_journal_confirmation() {
    offline(|base, script| {
        assert!(matches!(install(&base, "9.0.2", None, None, |_| {}), Ended::Done { .. }));
        {
            let journal = Journal::open(&base.data).unwrap();
            let mut record = journal.0.read::<serde_json::Value>("transaction.json").unwrap().unwrap();
            record["phase"] = "Proposed".into();
            journal.0.save("transaction.json", &record).unwrap();
        }
        // Rollback must work without launching the outgoing clients.
        let current = base.data.join(".rex-ox-installer-v1/current/bin/rex-gui");
        std::fs::write(current, b"damaged").unwrap();
        check_saved_rollback(&base, script);
    });
}

#[test]
fn interrupted_second_upgrade_can_advance_after_confirmed_offline_rollback() {
    interrupted_second_upgrade(false);
}

#[test]
fn interrupted_second_upgrade_can_advance_after_retrying_a_failed_rollback() {
    interrupted_second_upgrade(true);
}

fn interrupted_second_upgrade(fail_first: bool) {
    offline(|first, script| {
        assert!(matches!(install(&first, "9.0.2", None, None, |_| {}), Ended::Done { .. }));
        let second = first.reread().unwrap();
        assert!(second.previous);
        // Stop after the installer switches, before change() inspects the result.
        let proposed = {
            let journal = Journal::open(&second.data).unwrap();
            let before = journal.inspect(&second).unwrap();
            update(&second, &journal, &before, "9.0.3", None, None, |_| {}).unwrap();
            let record = journal.0.read::<serde_json::Value>("transaction.json").unwrap().unwrap();
            assert_eq!(record["previous"], first.selected.to_str().unwrap());
            assert_eq!(record["phase"], "Proposed");
            record
        };
        if fail_first {
            let failed =
                Command::new("/bin/sh").arg(script).arg("--rollback").env("LATE_COLLISION", "switch").output().unwrap();
            assert!(!failed.status.success());
            assert!(String::from_utf8_lossy(&failed.stderr).contains("selector rename failure"));
            assert_eq!(second.reread().unwrap().selected.to_str().unwrap(), proposed["target"]);
        }
        terminal(script, &["--rollback"]);
        let restored = second.reread().unwrap();
        assert_eq!(restored.selected, second.selected);
        assert!(!restored.previous);
        {
            let journal = Journal::open(&restored.data).unwrap();
            assert!(journal.suppressed("9.0.3").unwrap());
            // A per-version suppression marker alone cannot settle another
            // proposal, even against the same selected release.
            for field in ["target", "previous"] {
                let mut conflict = proposed.clone();
                conflict[field] = "release.aaaaaaaa".into();
                journal.0.save("transaction.json", &conflict).unwrap();
                assert_eq!(journal.inspect(&restored).unwrap_err().kind(), io::ErrorKind::InvalidData);
                assert_eq!(journal.0.read::<serde_json::Value>("transaction.json").unwrap().unwrap(), conflict);
            }
            journal.0.save("transaction.json", &proposed).unwrap();
            assert_eq!(journal.inspect(&restored).unwrap().version, "9.0.2");
            assert_eq!(
                journal.0.read::<serde_json::Value>("transaction.json").unwrap().unwrap()["phase"],
                "RolledBack"
            );
            assert!(!journal.suppressed("9.0.4").unwrap());
        }
        assert!(matches!(install(&restored, "9.0.4", None, None, |_| {}), Ended::Done { .. }));
        let fourth = restored.reread().unwrap();
        let journal = Journal::open(&fourth.data).unwrap();
        let pair = journal.inspect(&fourth).unwrap();
        assert_eq!(pair.version, "9.0.4");
        assert_eq!(pair.previous.unwrap().version, "9.0.2");
        assert!(journal.suppressed("9.0.3").unwrap());
    });
}

#[test]
fn neither_terminal_selection_resolves_an_outstanding_proposal() {
    offline(|tarball, script| {
        let installed = mixed_update(&tarball, script);
        let journal = Journal::open(&installed.data).unwrap();
        let mut record = journal.0.read::<serde_json::Value>("transaction.json").unwrap().unwrap();
        record["phase"] = "Proposed".into();
        journal.0.save("transaction.json", &record).unwrap();
        let conflict = || {
            let current = installed.reread().unwrap();
            assert_eq!(journal.inspect(&current).unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert_eq!(journal.0.read::<serde_json::Value>("transaction.json").unwrap().as_ref(), Some(&record));
        };
        conflict();
        terminal(script, &["--rollback"]);
        conflict();
    });
}

#[test]
fn guarded_rollback_rejects_a_changed_predecessor_or_missing_pair() {
    offline(|tarball, _| {
        assert!(matches!(install(&tarball, "9.0.2", None, None, |_| {}), Ended::Done { .. }));
        let installed = tarball.reread().unwrap();
        let mut expected = Journal::open(&installed.data).unwrap().inspect(&installed).unwrap();
        let original = expected.clone();
        expected.previous.as_mut().unwrap().identity = "b".repeat(64);
        assert_eq!(rollback_pair(&installed, Some(&expected)), Err(Ended::Unknown));
        assert_eq!(installed.reread().unwrap(), installed);
        let store = installed.data.join(".rex-ox-installer-v1");
        std::fs::remove_file(store.join(&installed.selected).join(".previous")).unwrap();
        assert_eq!(rollback_pair(&installed, Some(&original)), Err(Ended::Unknown));
        assert_eq!(installed.reread().unwrap().selected, installed.selected);
    });
}

pub(in crate::updates) fn publish_newer(dir: &Path) {
    let release = listing::Release {
        version: "9.0.3".into(),
        url: "https://github.com/zzwong/rex-ox/releases/tag/v9.0.3".into(),
    };
    let now = latest::millis(SystemTime::now());
    let state = latest::State::default().record(&Ok(release), now, Duration::ZERO);
    latest::save(dir, &state).unwrap();
}

#[test]
fn background_prepare_respects_a_peer_opt_out_between_requests_and_leaves_manual_install_available() {
    use crate::settings::Settings;
    offline(|tarball, _| {
        let settings = Settings::settings_path().unwrap();
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(&settings, "{").unwrap();
        assert!(Settings::read_committed().is_err());
        std::fs::write(&settings, r#"{"download_updates_automatically":true}"#).unwrap();
        assert!(tarball.fresh());
        {
            let journal = Journal::open(&tarball.data).unwrap();
            let before = journal.inspect(&tarball).unwrap();
            let cache = Cache::open(&tarball).unwrap();
            let calls = std::cell::Cell::new(0);
            let allowed = || {
                let saved = Settings::read_committed().unwrap();
                calls.set(calls.get() + 1);
                if calls.get() == 1 {
                    terminal_write(&settings);
                }
                saved.download_updates_automatically == Some(true)
            };
            let result = prepare(&tarball, &journal, &cache, &before, "9.0.2", &mut |_| {}, Some(&allowed));
            assert!(result.is_err());
            assert!(calls.get() >= 2);
            assert!(cache.lookup(&before).unwrap().is_none());
        }
        assert_eq!(inspect(&tarball).unwrap().version, "9.0.1");
        assert_eq!(
            install(&tarball, "9.0.2", None, None, |_| {}),
            Ended::Done { version: Some("9.0.2".into()), unchanged: false }
        );
    });

    fn terminal_write(path: &Path) {
        assert!(
            Command::new("/bin/sh")
                .args(["-c", r#"echo '{"download_updates_automatically":false}' > "$1""#, "settings"])
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
    }
}

#[test]
fn inspection_waits_for_inherited_locks_after_cancellation() {
    offline(|tarball, _| {
        // Model a helper that outlives the reaped installer shell. Hold the
        // same locks without depending on how the host shell handles TERM.
        let journal = Journal::open(&tarball.data).unwrap();
        let cache = Cache::open(&tarball).unwrap();
        let helper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop((cache, journal));
        });
        let result = inspect(&tarball);
        helper.join().unwrap();
        let snapshot = result.unwrap();
        assert_eq!(snapshot.version, "9.0.1");
        assert!(snapshot.ready.is_none());
    });
}

#[test]
fn inspection_still_reports_a_busy_installer() {
    offline(|tarball, _| {
        let _journal = Journal::open(&tarball.data).unwrap();
        assert!(matches!(inspect(&tarball), Err(error) if error.kind() == io::ErrorKind::WouldBlock));
    });
}

#[test]
fn idle_rearm_accepts_the_same_background_receipt_after_later() {
    offline(|tarball, _| {
        let offered = "9.0.2";
        let shown = {
            let journal = Journal::open(&tarball.data).unwrap();
            let before = journal.inspect(&tarball).unwrap();
            let cache = Cache::open(&tarball).unwrap();
            prepare(&tarball, &journal, &cache, &before, offered, &mut |_| {}, Some(&|| true)).unwrap()
        };
        assert!(shown.background);
        let first = pin(&tarball, offered, Some(&shown)).unwrap();
        assert!(!first.background);
        crate::updates::notice::dismiss(offered).unwrap();
        assert_eq!(pin(&tarball, offered, Some(&shown)).unwrap(), first);
        let mut changed = shown;
        changed.receipt = "0".repeat(64);
        assert!(matches!(pin(&tarball, offered, Some(&changed)), Err(Ended::Refused(_))));
    });
}

#[test]
fn veto_at_click_retires_the_saved_offer() {
    offline(|tarball, _| {
        let saved = {
            let journal = Journal::open(&tarball.data).unwrap();
            let before = journal.inspect(&tarball).unwrap();
            let cache = Cache::open(&tarball).unwrap();
            prepare(&tarball, &journal, &cache, &before, "9.0.2", &mut |_| {}, None).unwrap()
        };
        let dir = crate::last_session::state_dir().unwrap();
        publish_newer(&dir);
        let result = install(&tarball, "9.0.2", Some(&saved), None, |_| panic!("started a superseded update"));
        assert_eq!(result, Ended::Refused(Some("The offer changed. Check for updates again.".into())));
        latest::age(&dir, latest::INTERVAL);
        assert_eq!(inspect(&tarball).unwrap().ready, None);
    });
}

fn veto_then(change: impl FnOnce(&Path)) {
    offline(|tarball, _| {
        let dir = crate::last_session::state_dir().unwrap();
        let result = install(&tarball, "9.0.2", None, None, |phase| match phase {
            Phase::Prepared => publish_newer(&dir),
            Phase::Installing => panic!("approved a superseded offer"),
            _ => (),
        });
        change(&dir);
        let snapshot = inspect(&tarball).unwrap();
        assert_eq!(snapshot.version, "9.0.1");
        assert_eq!(snapshot.ready, None);
        assert_eq!(result, Ended::Refused(Some("The offer changed. Check for updates again.".into())));
    });
}

#[test]
fn veto_then_failed_check_does_not_revive_download() {
    veto_then(|dir| {
        let now = latest::millis(SystemTime::now());
        let state = latest::load(dir, now).unwrap().record(&Err(listing::Error::Unavailable), now, Duration::ZERO);
        latest::save(dir, &state).unwrap();
    });
}

#[test]
fn veto_then_aged_result_does_not_revive_download() {
    veto_then(|dir| latest::age(dir, latest::INTERVAL));
}

#[test]
fn renumber_after_install_allows_a_manual_check_download_and_offline_rollback() {
    offline_with(&["--renumber"], |base, script| {
        assert!(matches!(install(&base, "9.0.2", None, None, |_| {}), Ended::Done { .. }));
        let current = base.reread().unwrap();
        let original = Journal::open(&base.data).unwrap().inspect(&current).unwrap();
        let device = Path::new(&env::var_os("HOME").unwrap()).join("device");
        for number in ["62", "51", "62"] {
            std::fs::write(&device, number).unwrap();
            let reopened = Tarball::at(&base.data).unwrap();
            let snapshot = inspect(&reopened).unwrap();
            assert_eq!(snapshot.version, "9.0.2");
            assert!(reopened.previous);
        }
        assert_eq!(rollback_pair(&current, Some(&original)), Err(Ended::Unknown));
        let reopened = Tarball::at(&base.data).unwrap();
        let snapshot = inspect(&reopened).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let outcome =
            runtime.block_on(crate::updates::check::manual(&snapshot.version, || std::fs::File::open(script), async {
                Ok(listing::Release {
                    version: "9.0.3".into(),
                    url: "https://github.com/zzwong/rex-ox/releases/tag/v9.0.3".into(),
                })
            }));
        assert_eq!(outcome.offered(std::time::Instant::now()), Some("9.0.3"));
        assert_eq!(pin(&reopened, "9.0.3", None).unwrap().version, "9.0.3");
        assert_eq!(rollback(&reopened), Ended::Done { version: Some("9.0.1".into()), unchanged: false });
        assert_eq!(inspect(&Tarball::at(&base.data).unwrap()).unwrap().version, "9.0.1");
    });
}

#[test]
fn renumber_does_not_settle_an_interrupted_switch_or_accept_a_changed_release() {
    offline_with(&["--renumber"], |base, _| {
        assert!(matches!(install(&base, "9.0.2", None, None, |_| {}), Ended::Done { .. }));
        let current = base.reread().unwrap();
        let journal = Journal::open(&base.data).unwrap();
        let mut record = journal.0.read::<serde_json::Value>("transaction.json").unwrap().unwrap();
        std::fs::write(Path::new(&env::var_os("HOME").unwrap()).join("device"), "62").unwrap();
        for phase in ["Proposed", "Unchanged", "RolledBack"] {
            record["phase"] = phase.into();
            journal.0.save("transaction.json", &record).unwrap();
            assert!(journal.inspect(&current).is_err());
        }
        record["phase"] = "Installed".into();
        journal.0.save("transaction.json", &record).unwrap();
        let store = base.data.join(".rex-ox-installer-v1");
        for release in [&base.selected, &current.selected] {
            let file = store.join(release).join("bin/rex-tui");
            let original = std::fs::read(&file).unwrap();
            std::fs::write(&file, "damaged").unwrap();
            assert!(journal.inspect(&current).is_err());
            std::fs::write(&file, original).unwrap();
        }
        assert_eq!(journal.inspect(&current).unwrap().version, "9.0.2");
    });
}

#[test]
fn renumber_requires_both_original_inventories_even_after_a_successful_recheck() {
    use sha2::{Digest, Sha256};
    use std::fs;
    offline_with(&["--renumber"], |base, _| {
        assert!(matches!(install(&base, "9.0.2", None, None, |_| {}), Ended::Done { .. }));
        let current = base.reread().unwrap();
        let journal = Journal::open(&base.data).unwrap();
        let device = Path::new(&env::var_os("HOME").unwrap()).join("device");
        let saved = journal.0.path().join(format!("verified-{}.json", base.selected.to_str().unwrap()));
        // An older first upgrade has no independent predecessor receipt.
        fs::remove_file(&saved).unwrap();
        fs::write(&device, "62").unwrap();
        assert!(journal.inspect(&current).is_err());
        assert!(!saved.exists());
        fs::write(&device, "51").unwrap();
        let original = journal.inspect(&current).unwrap();
        assert!(saved.exists());
        fs::write(&device, "62").unwrap();
        let mut running_old = current.clone();
        running_old.release.clone_from(&base.selected);
        assert!(journal.installed_pair(&running_old).is_err());
        let store = base.data.join(".rex-ox-installer-v1");
        for release in [&base.selected, &current.selected] {
            let file = store.join(release).join("bin/rex-tui");
            let inventory = store.join(release).join(".payload.sha256");
            let content = fs::read_to_string(&file).unwrap();
            let hashes = fs::read_to_string(&inventory).unwrap();
            let replacement = format!("#!/bin/sh\necho ran > \"$HOME/probed\"\n{content}");
            let hash =
                |text: &str| Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>();
            let changed = hashes.replace(&hash(&content), &hash(&replacement));
            assert_ne!(changed, hashes);
            fs::write(&file, replacement).unwrap();
            fs::write(&inventory, changed).unwrap();
            if release == &current.selected {
                let link = store.join(release).join(".previous");
                fs::remove_file(&link).unwrap();
                assert!(journal.inspect(&current).is_err());
                std::os::unix::fs::symlink(&base.selected, link).unwrap();
            }
            assert!(journal.inspect(&current).is_err());
            assert!(!device.with_file_name("probed").exists());
            fs::write(&file, content).unwrap();
            fs::write(&inventory, hashes).unwrap();
            let checked = journal.inspect(&current).unwrap();
            assert_ne!(checked.identity, original.identity);
            assert!(journal.0.path().join("transaction.json").is_file());
        }
    });
}
