use super::*;
use crate::attention::TabFlags;
use serde_json::{Value, json};

const ADDRESS: &str = "/badge-fixture";
const SESSION: &str = "s";

fn fixture_view(windows: &[(&str, &[&str])]) -> Value {
    json!({"session_id": SESSION, "windows": windows.iter().map(|(window, blocks)| json!({
        "window_id": window,
        "layers": [{"blocks": blocks.iter().map(|b| json!({"block_id": b, "flavor": "com.superlogical.terminal.shell"})).collect::<Vec<_>>()}],
    })).collect::<Vec<_>>()})
}

fn source<'a>(activity: &'a Activity, view: &'a Value, kind: SourceKind, revision: u64, window: u64) -> HostSource<'a> {
    HostSource {
        address: ADDRESS.to_owned(),
        list: None,
        sessions: vec![SessionSource {
            session: SESSION,
            revision,
            view_at: Instant::now(),
            kind,
            window,
            tabs: Tabs::View(SessionView::of(view)),
            activity,
            attention: None,
        }],
    }
}

fn apply(activity: &mut Activity, block: &str, id: &str, state: &str, second: u8, progress: u8) {
    activity.apply(SESSION, block, "program_status_changed", &json!({
        "id": id,
        "record": {"state": state, "progress": progress, "updated_at": format!("2026-01-01T00:00:{second:02}Z"), "owner": {"pid": 1, "name": "worker"}},
    }));
}

fn ack(activity: &Activity, block: &str, id: &str) -> Acknowledgement {
    let terminal = &activity.terminals[block];
    Acknowledgement {
        address: ADDRESS.to_owned(),
        session: SESSION.to_owned(),
        block: block.to_owned(),
        id: id.to_owned(),
        record: terminal.records[id].clone(),
        at: terminal.status_at.unwrap(),
    }
}

#[test]
fn delayed_empty_observer_sample_cannot_retire_a_new_live_report() {
    let requested_at = Instant::now();
    let mut attached = Activity::default();
    apply(&mut attached, "b", "", "blocked", 1, 0);
    let mut observed = Activity::default();
    observed.load_at(SESSION, "b", &json!({"records": []}), requested_at);

    let mut history = BlockHistory::default();
    history.accept(&attached.terminals["b"], |_| OngoingSeen::default());
    history.accept(&observed.terminals["b"], |_| OngoingSeen::default());
    assert!(history.reports[""].matches(&attached.terminals["b"].records[""]));
}

#[test]
fn eligibility_matrix_is_independent_of_alert_and_tab_channels() {
    let base = Settings::default();
    for state in [State::Idle, State::Working, State::Blocked, State::Done, State::Error] {
        assert_eq!(badge_eligible(&base, state), matches!(state, State::Blocked | State::Done | State::Error));
        for global in [false, true] {
            for master in [false, true] {
                for channel in [false, true] {
                    let mut settings = Settings {
                        dock_badge: global,
                        show_activity_in_tabs: false,
                        show_system_notifications: false,
                        play_sounds: false,
                        ..base.clone()
                    };
                    let rule = match state {
                        State::Idle => {
                            assert!(!badge_eligible(&settings, state));
                            continue;
                        }
                        State::Working => &mut settings.working_rule,
                        State::Blocked => &mut settings.blocked_rule,
                        State::Done => &mut settings.done_rule,
                        State::Error => &mut settings.error_rule,
                    };
                    rule.enabled = master;
                    rule.dock_badge = channel;
                    rule.tabs = false;
                    rule.notifications = false;
                    rule.play_sound = false;
                    assert_eq!(badge_eligible(&settings, state), global && master && channel);
                }
            }
        }
    }
}

#[test]
fn desktop_id_matches_the_packaged_entry_and_icon() {
    let entry = include_str!("../../../../packaging/linux/io.github.zzwong.RexOx.desktop");
    assert_eq!(entry.lines().find_map(|line| line.strip_prefix("Name=")), Some("Rex Ox"));
    assert!(entry.lines().any(|line| line.strip_prefix("StartupWMClass=") == Some(crate::DESKTOP_APP_ID)));
    assert!(entry.lines().any(|line| line.strip_prefix("Icon=") == Some(crate::DESKTOP_APP_ID)));
    let icon = include_bytes!("../../../../packaging/linux/icons/hicolor/256x256/apps/io.github.zzwong.RexOx.png");
    assert!(icon.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[test]
fn unhydrated_attachment_does_not_clear_a_known_observed_record() {
    let mut history = HostHistory::default();
    let mut store = Store::at(None, ADDRESS);
    let settings = Settings::default();
    let view = fixture_view(&[("tab", &["b"])]);
    let mut a = Activity::default();
    let mut b = Activity::default();
    apply(&mut a, "b", "", "blocked", 1, 0);
    assert_eq!(
        history.count(
            ADDRESS,
            &settings,
            &[source(&a, &view, SourceKind::Observed, 1, 1), source(&b, &view, SourceKind::Attached, 2, 2),],
            [].iter(),
            &mut store
        ),
        1
    );
    b.load(SESSION, "b", &json!({"records": []}));
    assert_eq!(
        history.count(
            ADDRESS,
            &settings,
            &[source(&a, &view, SourceKind::Observed, 1, 1), source(&b, &view, SourceKind::Attached, 2, 2),],
            [].iter(),
            &mut store
        ),
        0
    );
}

#[test]
fn host_session_and_window_make_the_tab_key() {
    let a = BadgeTabKey { address: "a", session: "s", window: "w" };
    let b = BadgeTabKey { address: "b", ..a };
    let c = BadgeTabKey { session: "t", ..a };
    assert_eq!(count_unseen_tabs([a, a, b, c, b]), 3);
}

#[test]
fn counts_records_and_panes_once_per_real_tab_and_ignores_manual_flags() {
    let mut history = HostHistory::default();
    let mut store = Store::at(None, ADDRESS);
    let settings = Settings::default();
    let view = fixture_view(&[("tab", &["b", "c"]), ("other", &["d"]), ("blank", &["e"])]);
    let mut activity = Activity::default();
    apply(&mut activity, "b", "", "blocked", 1, 0);
    apply(&mut activity, "b", "child", "error", 2, 0);
    apply(&mut activity, "c", "", "done", 3, 0);
    apply(&mut activity, "d", "", "working", 4, 15);
    activity.apply(SESSION, "d", "program_status_removed", &json!({"ids": [""], "reason": "foreground"}));
    assert!(activity.terminals["d"].records[""].inferred);
    apply(&mut activity, "orphan", "", "blocked", 5, 0);
    store.set_tab(SESSION, "blank", TabFlags { unread: true, muted: false });
    let sources = [source(&activity, &view, SourceKind::Attached, 1, 1)];
    assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 2);
    store.set_tab(SESSION, "tab", TabFlags { unread: false, muted: true });
    assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 1);
    store.set_tab(SESSION, "tab", TabFlags::default());
    assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 2);
    assert_eq!(history.count(ADDRESS, &settings, &sources, [ack(&activity, "d", "")].iter(), &mut store), 1);
}

#[test]
fn viewed_blocked_episode_survives_progress_hydration_and_handoff() {
    let mut history = HostHistory::default();
    let mut store = Store::at(None, ADDRESS);
    let settings = Settings::default();
    let view = fixture_view(&[("tab", &["b"])]);
    let mut a = Activity::default();
    apply(&mut a, "b", "", "blocked", 1, 0);
    assert_eq!(
        history.count(
            ADDRESS,
            &settings,
            &[source(&a, &view, SourceKind::Attached, 1, 1)],
            [ack(&a, "b", "")].iter(),
            &mut store
        ),
        0
    );
    apply(&mut a, "b", "", "blocked", 2, 50);
    let mut b = Activity::default();
    b.load(
        SESSION,
        "b",
        &json!({"records": [{"state": "blocked", "progress": 50, "updated_at": "2026-01-01T00:00:02Z"}]}),
    );
    let sources = [source(&a, &view, SourceKind::Attached, 1, 1), source(&b, &view, SourceKind::Attached, 1, 2)];
    assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 0);
    assert_eq!(history.count(ADDRESS, &settings, &sources[1..], [].iter(), &mut store), 0);
    // A cold history only gets the latest progress timestamp from hydration.
    assert_eq!(HostHistory::default().count(ADDRESS, &settings, &sources[1..], [].iter(), &mut store), 1);
    apply(&mut b, "b", "", "working", 3, 70);
    apply(&mut b, "b", "", "blocked", 4, 80);
    let sources = [source(&b, &view, SourceKind::Attached, 1, 2)];
    assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 1);
    b.apply(SESSION, "b", "program_status_removed", &json!({"ids": [""], "reason": "clear"}));
    let sources = [source(&b, &view, SourceKind::Attached, 1, 2), source(&a, &view, SourceKind::Observed, 1, 1)];
    assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 0);
    assert_eq!(history.count(ADDRESS, &settings, &sources[1..], [].iter(), &mut store), 0);
}

#[test]
fn restart_restores_a_seen_root_without_acknowledging_an_older_child() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("attention.json");
    let settings = Settings::default();
    let view = fixture_view(&[("tab", &["b"])]);
    {
        let mut history = HostHistory::default();
        let mut store = Store::at(Some(path.clone()), ADDRESS);
        let mut activity = Activity::default();
        // The active window sees a live root update before a full status sample.
        apply(&mut activity, "b", "", "blocked", 2, 0);
        let sources = [source(&activity, &view, SourceKind::Attached, 1, 1)];
        assert_eq!(history.count(ADDRESS, &settings, &sources, [ack(&activity, "b", "")].iter(), &mut store), 0);
        apply(&mut activity, "b", "child", "blocked", 5, 0);
        apply(&mut activity, "b", "", "blocked", 9, 80);
        let sources = [source(&activity, &view, SourceKind::Attached, 1, 1)];
        assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 1);
        store.wait_saved();
    }

    let mut history = HostHistory::default();
    let mut store = Store::persisted_at(&path, ADDRESS);
    let mut activity = Activity::default();
    activity.load(
        SESSION,
        "b",
        &json!({"records": [
            {"state": "blocked", "updated_at": "2026-01-01T00:00:09Z"},
            {"id": "child", "state": "blocked", "updated_at": "2026-01-01T00:00:05Z"},
            {"id": "older-child", "state": "blocked", "updated_at": "2026-01-01T00:00:01Z"}
        ]}),
    );
    let sources = [source(&activity, &view, SourceKind::Attached, 1, 1)];
    assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 1);
    // The cold read may make root look new. Seeing it must not mark either child.
    assert_eq!(history.count(ADDRESS, &settings, &sources, [ack(&activity, "b", "")].iter(), &mut store), 1);
    assert_eq!(history.count(ADDRESS, &settings, &sources, [ack(&activity, "b", "child")].iter(), &mut store), 1);
    assert_eq!(history.count(ADDRESS, &settings, &sources, [ack(&activity, "b", "older-child")].iter(), &mut store), 0);
}

#[test]
fn ongoing_progress_does_not_rewrite_attention_with_or_without_badges() {
    use std::{fs, os::unix::fs::MetadataExt};

    for dock_badge in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("attention.json");
        let mut store = Store::at(Some(path.clone()), ADDRESS);
        let mut history = HostHistory::default();
        let mut settings = Settings { dock_badge, ..Settings::default() };
        settings.working_rule.dock_badge = true;
        let view = fixture_view(&[("tab", &["b"])]);
        let mut activity = Activity::default();
        for (id, state) in [("", "blocked"), ("child", "working")] {
            apply(&mut activity, "b", id, state, 1, 0);
        }
        let sources = [source(&activity, &view, SourceKind::Attached, 1, 1)];
        assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), i64::from(dock_badge));
        assert!(!path.exists(), "a quiet recompute does not create attention.json");
        assert!(!path.with_extension("lock").exists());
        let viewed = [ack(&activity, "b", ""), ack(&activity, "b", "child")];
        assert_eq!(history.count(ADDRESS, &settings, &sources, viewed.iter(), &mut store), 0);
        store.wait_saved();
        // Hold the original inode open so an atomic replacement cannot happen
        // to reuse it. A content-only comparison could miss an identical rewrite.
        let saved = fs::File::open(&path).unwrap();
        let entry_times = fs::read(&path).unwrap();
        let initial = Store::persisted_at(&path, ADDRESS);
        assert_eq!(initial.ongoing_seen(SESSION, "b", "").blocked_seen, viewed[0].record.since);
        assert_eq!(initial.ongoing_seen(SESSION, "b", "child").working_seen, viewed[1].record.since);

        for (second, active) in [(2, false), (3, true)] {
            for (id, state) in [("", "blocked"), ("child", "working")] {
                apply(&mut activity, "b", id, state, second, second * 20);
            }
            let sources = [source(&activity, &view, SourceKind::Attached, 1, 1)];
            let viewed = [ack(&activity, "b", ""), ack(&activity, "b", "child")];
            let acks = if active { &viewed[..] } else { &[] };
            assert_eq!(history.count(ADDRESS, &settings, &sources, acks.iter(), &mut store), 0);
            assert_eq!(fs::metadata(&path).unwrap().ino(), saved.metadata().unwrap().ino());
            assert_eq!(fs::read(&path).unwrap(), entry_times);
        }
        settings.dock_badge = true;
        let sources = [source(&activity, &view, SourceKind::Attached, 1, 1)];
        assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 0);
    }
}

#[test]
fn seen_progress_does_not_recreate_a_pruned_watermark_or_take_the_file_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("attention.json");
    let mut store = Store::at(Some(path.clone()), ADDRESS);
    let mut history = HostHistory::default();
    let settings = Settings::default();
    let view = fixture_view(&[("tab", &["b"])]);
    let mut activity = Activity::default();
    apply(&mut activity, "b", "", "blocked", 1, 0);
    let sources = [source(&activity, &view, SourceKind::Attached, 1, 1)];
    assert_eq!(history.count(ADDRESS, &settings, &sources, [ack(&activity, "b", "")].iter(), &mut store), 0);
    assert!(store.ongoing_seen(SESSION, "b", "").blocked_seen.is_some());
    store.keep_terminals(SESSION, &HashSet::new());
    store.wait_saved();
    let lock = path.with_extension("lock");
    std::fs::remove_file(&lock).unwrap();
    let mut store = Store::at(Some(path), ADDRESS);
    assert_eq!(store.ongoing_seen(SESSION, "b", ""), OngoingSeen::default());

    apply(&mut activity, "b", "", "blocked", 2, 50);
    let sources = [source(&activity, &view, SourceKind::Attached, 1, 1)];
    assert_eq!(history.count(ADDRESS, &settings, &sources, [ack(&activity, "b", "")].iter(), &mut store), 0);
    assert!(!lock.exists(), "progress didn't even open the lock file");
}

#[test]
fn active_nonpreferred_source_acknowledges_when_badges_are_disabled() {
    let mut history = HostHistory::default();
    let mut store = Store::at(None, ADDRESS);
    let mut settings = Settings { dock_badge: false, ..Settings::default() };
    let view = fixture_view(&[("tab", &["b"])]);
    let mut a = Activity::default();
    apply(&mut a, "b", "job", "blocked", 1, 0);
    let mut b = Activity::default();
    apply(&mut b, "b", "job", "blocked", 2, 50);
    let sources = [source(&a, &view, SourceKind::Attached, 1, 1), source(&b, &view, SourceKind::Attached, 1, 2)];
    assert_eq!(history.count(ADDRESS, &settings, &sources, [ack(&a, "b", "job")].iter(), &mut store), 0);
    settings.dock_badge = true;
    assert_eq!(history.count(ADDRESS, &settings, &sources[1..], [].iter(), &mut store), 0);
}

#[test]
fn late_earlier_entry_still_acknowledges_provisionally_hydrated_episode() {
    let mut history = HostHistory::default();
    let mut store = Store::at(None, ADDRESS);
    let settings = Settings::default();
    let view = fixture_view(&[("tab", &["b"])]);
    let mut hydrated = Activity::default();
    hydrated.load(SESSION, "b", &json!({"records": [{"state": "blocked", "updated_at": "2026-01-01T00:00:02Z"}]}));
    assert_eq!(
        history.count(
            ADDRESS,
            &settings,
            &[source(&hydrated, &view, SourceKind::Attached, 1, 1)],
            [].iter(),
            &mut store
        ),
        1
    );
    let mut late = Activity::default();
    apply(&mut late, "b", "", "blocked", 1, 0);
    let viewed = [ack(&late, "b", "")];
    let sources =
        [source(&hydrated, &view, SourceKind::Attached, 1, 1), source(&late, &view, SourceKind::Attached, 1, 2)];
    assert_eq!(history.count(ADDRESS, &settings, &sources, viewed.iter(), &mut store), 0);
    assert_eq!(history.count(ADDRESS, &settings, &sources[..1], [].iter(), &mut store), 0);
}

#[test]
fn a_duplicate_inferred_finish_does_not_become_unseen_again() {
    let mut history = HostHistory::default();
    let mut store = Store::at(None, ADDRESS);
    let settings = Settings::default();
    let view = fixture_view(&[("tab", &["b"])]);
    let mut a = Activity::default();
    let mut b = Activity::default();
    for activity in [&mut a, &mut b] {
        apply(activity, "b", "", "working", 1, 0);
        activity.apply(SESSION, "b", "program_status_removed", &json!({"ids": [""], "reason": "foreground"}));
    }
    assert_eq!(
        history.count(
            ADDRESS,
            &settings,
            &[source(&a, &view, SourceKind::Attached, 1, 1)],
            [ack(&a, "b", "")].iter(),
            &mut store
        ),
        0
    );
    assert_eq!(
        history.count(ADDRESS, &settings, &[source(&b, &view, SourceKind::Attached, 1, 2)], [].iter(), &mut store),
        0
    );
}

#[test]
fn replacement_inventory_does_not_discard_a_viewed_surviving_episode() {
    let mut history = HostHistory::default();
    let mut store = Store::at(None, ADDRESS);
    let settings = Settings::default();
    let view = fixture_view(&[("tab", &["b"])]);
    let mut a = Activity::default();
    apply(&mut a, "b", "", "blocked", 1, 0);
    assert_eq!(
        history.count(ADDRESS, &settings, &[source(&a, &view, SourceKind::Attached, 2, 1)], [].iter(), &mut store),
        1
    );
    assert_eq!(
        history.count(
            ADDRESS,
            &settings,
            &[source(&a, &view, SourceKind::Attached, 1, 2)],
            [ack(&a, "b", "")].iter(),
            &mut store
        ),
        0
    );
    assert_eq!(
        history.count(ADDRESS, &settings, &[source(&a, &view, SourceKind::Attached, 2, 2)], [].iter(), &mut store),
        0
    );
}

#[test]
fn stale_survivor_uses_confirmed_membership_without_waiting_for_a_refresh() {
    let mut history = HostHistory::default();
    let mut store = Store::at(None, ADDRESS);
    let settings = Settings::default();
    let old = fixture_view(&[("keep", &["b"]), ("removed", &["c"])]);
    let new = fixture_view(&[("keep", &["b"]), ("added", &["d"])]);
    let mut survivor = Activity::default();
    apply(&mut survivor, "b", "", "blocked", 1, 0);
    apply(&mut survivor, "c", "", "blocked", 1, 0);
    let mut closing = Activity::default();
    apply(&mut closing, "d", "", "blocked", 1, 0);
    let sources =
        [source(&survivor, &old, SourceKind::Cached, 1, 1), source(&closing, &new, SourceKind::Attached, 2, 2)];
    assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 2);
    // Revision 1 stops contributing the removed tab but still has a live
    // report for the confirmed survivor. The closed source's report is gone.
    for _ in 0..3 {
        assert_eq!(history.count(ADDRESS, &settings, &sources[..1], [].iter(), &mut store), 1);
    }
    assert_eq!(history.count(ADDRESS, &settings, &[], [].iter(), &mut store), 0);
}

#[test]
fn equal_revision_survivor_cannot_undo_a_later_optimistic_close() {
    let mut history = HostHistory::default();
    let mut store = Store::at(None, ADDRESS);
    let settings = Settings::default();
    let open = fixture_view(&[("tab", &["b"])]);
    let closed = fixture_view(&[]);
    let mut activity = Activity::default();
    apply(&mut activity, "b", "", "blocked", 1, 0);
    let mut survivor = source(&activity, &open, SourceKind::Cached, 1, 1);
    let closing = source(&activity, &closed, SourceKind::Cached, 1, 2);
    assert_eq!(history.count(ADDRESS, &settings, std::slice::from_ref(&survivor), [].iter(), &mut store), 1);
    // The survivor handles a pre-close reply after the close was seen elsewhere.
    survivor.sessions[0].view_at = closing.sessions[0].view_at + Duration::from_millis(1);
    let mut sources = [survivor, closing];
    assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 0);
    assert_eq!(history.count(ADDRESS, &settings, &sources[..1], [].iter(), &mut store), 0);
    sources[0].sessions[0].revision = 2;
    assert_eq!(history.count(ADDRESS, &settings, &sources[..1], [].iter(), &mut store), 1);
}

#[test]
fn newer_inventory_vetoes_preferred_stale_membership_even_after_handoff() {
    let mut history = HostHistory::default();
    let mut store = Store::at(None, ADDRESS);
    let settings = Settings::default();
    let old = fixture_view(&[("tab", &["b"])]);
    let new = fixture_view(&[]);
    let mut activity = Activity::default();
    apply(&mut activity, "b", "", "blocked", 1, 0);
    let older = source(&activity, &old, SourceKind::Attached, 1, 1);
    assert_eq!(history.count(ADDRESS, &settings, &[older], [].iter(), &mut store), 1);
    let sources =
        [source(&activity, &old, SourceKind::Attached, 1, 1), source(&activity, &new, SourceKind::Observed, 2, 2)];
    assert_eq!(history.count(ADDRESS, &settings, &sources, [].iter(), &mut store), 0);
    assert_eq!(history.count(ADDRESS, &settings, &sources[..1], [].iter(), &mut store), 0);
    let mut delayed = source(&activity, &old, SourceKind::Attached, 3, 1);
    let sessions = [SessionEntry { id: SESSION.to_owned(), label: "Fixture".to_owned() }];
    delayed.list = Some((Instant::now(), 1, &sessions));
    let mut replacement = source(&activity, &old, SourceKind::Attached, 3, 1);
    replacement.list = Some((Instant::now(), 1, &[]));
    assert_eq!(history.count(ADDRESS, &settings, &[replacement], [].iter(), &mut store), 0);
    assert_eq!(history.count(ADDRESS, &settings, &[delayed], [].iter(), &mut store), 0);
}
