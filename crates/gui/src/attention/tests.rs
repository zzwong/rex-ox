use std::fs;

use super::*;
use crate::activity::State;

/// A session as `session.view` gives it, one terminal per tab.
fn view(front: &str, tabs: &[(&str, &str)]) -> Value {
    let windows: Vec<Value> =
        tabs.iter().map(|(w, b)| json!({"window_id": w, "layers": [{"blocks": [{"block_id": b}]}]})).collect();
    json!({"session_id": "s1", "active_window_id": front, "windows": windows})
}

/// A `program_status` result holding one root record, as preview.23
/// and r9 give it.
fn status(state: &str, app: &str, at: &str) -> Value {
    json!({"records": [{"state": state, "app": app, "effective_app": app, "updated_at": at}]})
}

const T1: &str = "2026-11-25T10:11:25.038330035-05:00";
const T2: &str = "2026-11-25T10:11:25.119031121-05:00";
const T3: &str = "2026-11-25T10:20:00-05:00";

fn at(s: &str) -> SystemTime {
    crate::activity::parse_rfc3339(s).unwrap()
}

#[test]
fn a_disabled_pending_winner_does_not_discard_a_finish() {
    let mut pending = PendingOutcomes::default();
    let record = |state, time| {
        let mut a = Activity::default();
        a.load("s", "b", &status(state, "fixture", time));
        a.terminals.remove("b").unwrap().records.remove("").unwrap()
    };
    pending.note(Arrival { block: "finish".into(), record: record("done", T2) });
    pending.note(Arrival { block: "failure".into(), record: record("error", T3) });
    pending.note(Arrival { block: "finish".into(), record: record("done", T1) });
    assert_eq!(pending.best(|_| true).unwrap().state, State::Error);
    let mut s = crate::settings::Settings::default();
    s.error_rule.enabled = false;
    let done = pending.best(|p| crate::notify::tab_shows_state(&s, p.arrival.record.state)).unwrap();
    assert_eq!((done.state, done.at), (State::Done, Some(at(T2))));
}

#[test]
fn pending_tab_outcomes_keep_closed_panes_but_not_moved_panes() {
    let mut activity = Activity::default();
    for (block, state) in [("closed", "done"), ("moved", "error")] {
        activity.load("s", block, &status(state, "fixture", T1));
    }
    let mut pending = PendingOutcomes::default();
    pending.note_reports(&activity, ["closed", "moved"], |_| None);
    activity.forget("s", "closed");
    pending.close_pane("closed", "original");
    let belongs = |tab, block| move |p: &PendingOutcome| p.belongs_to(tab, |b| b == block);
    assert_eq!(pending.best(belongs("original", "remaining")).unwrap().state, State::Done);
    assert_eq!(pending.best(belongs("destination", "moved")).unwrap().state, State::Error);
    let mut tabs = HashMap::from([("original".to_owned(), pending)]);
    let moved = view("original", &[("original", "remaining"), ("destination", "moved")]);
    reassign_pending_tabs(&mut tabs, SessionView::of(&moved));
    tabs.get_mut("destination").unwrap().close_pane("moved", "destination");
    let closed = view("original", &[("original", "remaining"), ("destination", "another")]);
    reassign_pending_tabs(&mut tabs, SessionView::of(&closed));
    assert_eq!(tabs["original"].best(belongs("original", "remaining")).unwrap().state, State::Done);
    assert_eq!(tabs["destination"].best(belongs("destination", "another")).unwrap().state, State::Error);
}

#[test]
fn masked_outcomes_remain_seen_and_do_not_shadow_an_eligible_finish() {
    let mut a = Activity::default();
    a.load(
        "s",
        "b",
        &json!({"records":[
            {"id":"err", "state":"error", "updated_at":T2},
            {"id":"done", "state":"done", "updated_at":T1}
        ]}),
    );
    let mut settings = crate::settings::Settings::default();
    settings.error_rule.enabled = false;
    let state = |settings: &crate::settings::Settings, seen| {
        best_unseen_where(&a, ["b"], |_| seen, |r| crate::notify::tab_shows_state(settings, r.state))
            .map(|(_, r)| r.state)
    };
    assert_eq!(state(&settings, None), Some(State::Done));
    settings.done_rule.enabled = false;
    assert_eq!(state(&settings, None), None);
    let seen = newly_seen(&a, ["b"], |_| None);
    assert_eq!(seen, [("b".into(), at(T2))]);
    settings.error_rule.enabled = true;
    settings.done_rule.enabled = true;
    assert_eq!(state(&settings, Some(seen[0].1)), None);
}

#[test]
fn an_attach_marks_the_tabs_holding_a_finish_or_failure_not_yet_seen() {
    let v = view(
        "w-home",
        &[
            ("w-home", "b-home"),
            ("w-build", "b-build"),
            ("w-deploy", "b-deploy"),
            ("w-old", "b-old"),
            ("w-work", "b-work"),
        ],
    );
    let mut a = Activity::default();
    a.load("s1", "b-home", &status("error", "lint", T1));
    a.load("s1", "b-build", &status("done", "cargo", T1));
    a.load("s1", "b-deploy", &status("error", "deploy", T2));
    a.load("s1", "b-old", &status("done", "make", T1));
    a.load("s1", "b-work", &status("working", "pi", T2));
    // The finish in b-old was seen before the restart.
    let seen = |b: &str| (b == "b-old").then(|| at(T1));
    let m = marks(&a, SessionView::of(&v), |w| w == "w-home", seen);
    let tabs: Vec<_> = m
        .tabs
        .iter()
        .map(|(w, pending)| {
            let r = pending.best(|_| true).unwrap();
            (w.as_str(), r.state, r.app.as_deref())
        })
        .collect();
    assert_eq!(tabs, [("w-build", State::Done, Some("cargo")), ("w-deploy", State::Error, Some("deploy"))]);
    assert_eq!(m.seen, [("b-home".to_owned(), at(T1))], "the tab in front is on screen");
    // With the window in the background, the tab in front is unseen too.
    let m = marks(&a, SessionView::of(&v), |_| false, seen);
    assert_eq!(
        m.tabs.first().map(|(w, pending)| (w.as_str(), pending.best(|_| true).unwrap().state)),
        Some(("w-home", State::Error))
    );
    assert!(m.seen.is_empty());
}

#[test]
fn a_tab_shows_the_most_urgent_of_its_terminals_and_a_newer_finish_after_one_seen() {
    let v = json!({"session_id": "s1", "active_window_id": "w-home", "windows": [
        {"window_id": "w-home", "layers": [{"blocks": [{"block_id": "b-home"}]}]},
        {"window_id": "w-split", "layers": [{"blocks": [{"block_id": "b-left"}, {"block_id": "b-right"}]}]},
    ]});
    let mut a = Activity::default();
    a.load("s1", "b-left", &status("done", "cargo", T1));
    a.load("s1", "b-right", &status("error", "pytest", T1));
    let m = marks(&a, SessionView::of(&v), |w| w == "w-home", |_| None);
    assert_eq!(
        m.tabs.iter().map(|(w, pending)| (w.as_str(), pending.best(|_| true).unwrap().state)).collect::<Vec<_>>(),
        [("w-split", State::Error)]
    );
    assert_eq!(m.tabs[0].1.best(|p| p.arrival.record.state != State::Error).unwrap().state, State::Done);
    // Both were seen; then cargo finished again.
    a.stale();
    a.load("s1", "b-left", &status("done", "cargo", T3));
    let m = marks(&a, SessionView::of(&v), |w| w == "w-home", |_| Some(at(T2)));
    assert_eq!(
        m.tabs.iter().map(|(w, pending)| (w.as_str(), pending.best(|_| true).unwrap().state)).collect::<Vec<_>>(),
        [("w-split", State::Done)]
    );
    assert!(marks(&a, SessionView::of(&v), |w| w == "w-home", |_| Some(at(T3))).tabs.is_empty());
}

#[test]
fn a_session_off_screen_shows_its_most_urgent_unseen_outcome() {
    let mut a = Activity::default();
    a.load("s2", "b-tests", &status("error", "pytest", T1));
    a.load("s2", "b-docs", &status("done", "mdbook", T2));
    a.load("s3", "b-other", &status("error", "make", T2));
    let mark = session_mark(&a, "s2", |_| false, |_| None).unwrap();
    assert_eq!((mark.block.as_str(), mark.record.state), ("b-tests", State::Error));
    let mark = session_mark(&a, "s2", |_| false, |b| (b == "b-tests").then(|| at(T1))).unwrap();
    assert_eq!((mark.block.as_str(), mark.record.state), ("b-docs", State::Done));
    assert!(session_mark(&a, "s2", |_| false, |_| Some(at(T2))).is_none());
}

/// Marks for one background tab holding `record`, given what `store`
/// says was seen.
fn marked(store: &Store, record: Value) -> Option<State> {
    let v = view("w-home", &[("w-home", "b-home"), ("w-build", "b-build")]);
    let mut a = Activity::default();
    a.load("s1", "b-build", &record);
    marks(&a, SessionView::of(&v), |w| w == "w-home", |b| store.seen("s1", b))
        .tabs
        .first()
        .map(|(_, pending)| pending.best(|_| true).unwrap().state)
}

#[test]
fn the_first_attach_takes_what_the_server_holds_as_seen() {
    let dir = scratch("first-attach");
    let path = dir.join("attention.json");
    let mut s = Store::at(Some(path.clone()), "/run/a.sock");
    assert_eq!(marked(&s, status("error", "deploy", T1)), Some(State::Error), "nothing known yet");
    s.attached_at(at(T2));
    assert_eq!(marked(&s, status("error", "deploy", T1)), None, "already there at the first attach");
    assert_eq!(marked(&s, status("error", "deploy", T3)), Some(State::Error), "reported after it");
    // The next launch keeps the first attach's time, so a failure that
    // arrived in between, while the app was closed, still shows.
    s.wait_saved();
    assert_eq!(marked(&Store::persisted_at(&path, "/run/a.sock"), status("error", "deploy", T3)), Some(State::Error));
    let mut next = Store::at(Some(path), "/run/a.sock");
    next.attached_at(at(T3) + Duration::from_secs(60));
    assert_eq!(marked(&next, status("error", "deploy", T3)), Some(State::Error));
    assert_eq!(marked(&next, status("done", "cargo", T1)), None);
    // Another server is a first attach of its own.
    let other = Store::at(Some(dir.join("attention.json")), "/run/b.sock");
    assert_eq!(marked(&other, status("error", "deploy", T1)), Some(State::Error));
    next.wait_saved();
    let _ = fs::remove_dir_all(&dir);
}

const UNREAD: TabFlags = TabFlags { unread: true, muted: false };
const MUTED: TabFlags = TabFlags { unread: false, muted: true };

#[tokio::test]
async fn idle_profile_follows_external_replacements_and_removal() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let path = state.join("rex-gui/attention.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let profile = Profile::open(path.clone());
    let mut updates = profile.updates.subscribe();
    for flags in [UNREAD, MUTED, UNREAD, TabFlags::default()] {
        if flags == TabFlags::default() {
            fs::remove_file(&path).unwrap();
        } else {
            disk::update_at(&path, |memory| memory.set_tab("/run/a.sock", "s", "w", flags, SystemTime::now())).unwrap();
        }
        tokio::time::timeout(Duration::from_secs(5), updates.changed()).await.unwrap().unwrap();
        assert_eq!(profile.read(|memory| memory.tab("/run/a.sock", "s", "w")), flags);
        if flags == MUTED {
            fs::rename(&state, dir.path().join("old")).unwrap();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            // Force reconciliation without waiting for the fallback interval.
            profile.flush(Duration::ZERO);
            tokio::time::timeout(Duration::from_secs(5), updates.changed()).await.unwrap().unwrap();
            assert_eq!(profile.read(|memory| memory.tab("/run/a.sock", "s", "w")), TabFlags::default());
        }
    }
}

#[test]
fn tab_edits_leave_a_heartbeat_while_another_process_holds_the_lock() {
    use std::{sync::mpsc, thread};

    let dir = scratch("locked-heartbeat");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("attention.json");
    let mut fixture = hold_test_lock(&path);
    let mut one = Store::at(Some(path.clone()), "/run/a.sock");
    let mut two = Store::at(Some(path.clone()), "/run/a.sock");
    let profile = one.profile.as_ref().unwrap().clone();
    // Simulate data added by the lock holder after these windows opened.
    let mut external = Attention::default();
    external.set_tab("/run/b.sock", "other", "tab", MUTED, at(T1));
    external.set_tab("/run/a.sock", "s", "w", MUTED, at(T1));
    let original = external.to_json().to_string();
    fs::write(&path, &original).unwrap();
    let (heartbeat, observed) = mpsc::channel();
    let ui = thread::spawn(move || {
        for _ in 0..5000 {
            one.edit_tab("s", "w", TabEdit::Unread(true), true);
            two.edit_tab("s", "w", TabEdit::Unread(false), true);
        }
        one.set_tab("s", "move", MUTED);
        let transfer = two.capture_tab_transfer("s", "move", "d");
        one.keep_tabs("s", &HashSet::from(["w"]));
        two.edit_tab("s", "move", TabEdit::Unread(true), true);
        transfer.commit();
        one.see("d", "pane", at(T2));
        two.see("d", "pane", at(T1));
        assert_eq!(one.tab("d", "move"), TabFlags { muted: true, unread: true });
        assert!(!one.tab("s", "w").unread);
        heartbeat.send(()).unwrap();
    });
    let responsive = observed.recv_timeout(Duration::from_secs(1));
    let (queued, untouched) = (profile.queued(), fs::read_to_string(&path).unwrap() == original);
    drop(fixture.stdin.take());
    fixture.wait().unwrap();
    ui.join().unwrap();
    assert!(responsive.is_ok(), "tab edits blocked the heartbeat until the lock was released");
    assert!(queued <= 5, "more than five edits were queued: {queued}");
    assert!(untouched);
    assert!(profile.flush(Duration::from_secs(5)));
    let a = Store::persisted_at(&path, "/run/a.sock");
    assert_eq!(a.tab("s", "w"), MUTED, "the latest clear only clears its own flag");
    assert_eq!(a.tab("s", "move"), TabFlags::default());
    assert_eq!(a.tab("d", "move"), TabFlags { muted: true, unread: true });
    assert_eq!(a.seen("d", "pane"), Some(at(T2)));
    assert_eq!(Store::persisted_at(&path, "/run/b.sock").tab("other", "tab"), MUTED);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn malformed_attention_is_not_replaced_by_an_edit() {
    let dir = scratch("invalid-edit");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("attention.json");
    let original = b"{broken";
    fs::write(&path, original).unwrap();
    let mut store = Store::at(Some(path.clone()), "/run/a.sock");
    store.set_tab("s", "w", MUTED);
    wait_notice(&store);
    assert_eq!(store.tab("s", "w"), MUTED);
    assert_eq!(fs::read(&path).unwrap(), original);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn read_failure_keeps_cached_flags_and_recovers_after_the_file_is_restored() {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("attention.json");
    let mut store = Store::at(Some(path.clone()), "/run/a.sock");
    let mut other = Store::at(Some(path.clone()), "/run/b.sock");
    other.set_tab("unrelated", "w", UNREAD);
    store.wait_saved();
    let backup = dir.path().join("backup");
    let original = fs::read(&path).unwrap();
    fs::create_dir(&backup).unwrap();
    fs::write(backup.join("still-here"), b"not a state file").unwrap();
    // Keep the path present so a poll can only see the good file or a read error.
    let swap = || renameat_with(CWD, &path, CWD, &backup, RenameFlags::EXCHANGE).unwrap();
    swap();

    store.edit_tab("s", "w", TabEdit::Mute(Some(true)), true);
    wait_notice(&store);
    assert_eq!(other.tab("unrelated", "w"), UNREAD, "the last good read is still in memory");
    assert_eq!(fs::read(&backup).unwrap(), original);
    assert_eq!(fs::read(path.join("still-here")).unwrap(), b"not a state file");

    swap();
    store.wait_saved();
    assert_eq!(Store::persisted_at(&path, "/run/a.sock").tab("s", "w"), MUTED);
    assert_eq!(Store::persisted_at(&path, "/run/b.sock").tab("unrelated", "w"), UNREAD);
}

#[test]
fn an_unreadable_file_is_not_replaced_even_when_its_directory_is_writable() {
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        return; // root can read the otherwise unreadable file
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("attention.json");
    let original = br#"{"servers":{}}"#;
    fs::write(&path, original).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let err = disk::update_at(&path, |a| a.set_tab("host", "s", "w", MUTED, at(T1))).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read(path).unwrap(), original);
}

fn wait_notice(store: &Store) {
    let profile = store.profile.as_ref().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while profile.updates.borrow().notice == 0 {
        assert!(std::time::Instant::now() < deadline, "no save failure notice");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn tab_flags_survive_a_reload_and_go_with_their_tab_or_session() {
    let dir = scratch("tab-flags");
    let path = dir.join("attention.json");
    let mut s = Store::at(Some(path.clone()), "/run/a.sock");
    s.set_tab("s1", "w1", UNREAD);
    s.set_tab("s1", "w2", MUTED);
    s.set_tab("s2", "w3", TabFlags { unread: true, muted: true });
    s.wait_saved();
    let again = Store::persisted_at(&path, "/run/a.sock");
    assert_eq!(again.tab("s1", "w1"), UNREAD);
    assert_eq!(again.tab("s1", "w2"), MUTED);
    assert_eq!(again.tab("s2", "w3"), TabFlags { unread: true, muted: true });
    assert_eq!(Store::at(Some(path.clone()), "/run/b.sock").tab("s1", "w1"), TabFlags::default());
    assert_eq!(again.tab("s2", "w1"), TabFlags::default(), "sessions keep apart");

    s.keep_tabs("s1", &HashSet::from(["w2"]));
    assert_eq!(s.tab("s1", "w1"), TabFlags::default(), "a closed tab's flags go");
    s.set_tab("s1", "w2", TabFlags::default());
    s.keep_sessions(&HashSet::from(["s1"]));
    s.wait_saved();
    let again = Store::persisted_at(&path, "/run/a.sock");
    assert_eq!(again.flagged_tabs("s1").count() + again.flagged_tabs("s2").count(), 0);
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("\"tabs\""), "nothing left to write: {text}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn transfer_keeps_shared_source_flags_and_new_destination_flags() {
    let dir = scratch("transfer-flags");
    let path = dir.join("attention.json");
    let mover = Store::at(Some(path.clone()), "/run/a.sock");
    let mut observer = mover.clone();
    observer.set_tab("source", "tab", MUTED);
    assert_eq!(mover.tab("source", "tab"), MUTED, "windows share edits before save");
    let transfer = mover.capture_tab_transfer("source", "tab", "destination");
    observer.keep_tabs("source", &HashSet::new());
    observer.edit_tab("destination", "tab", TabEdit::Unread(true), true);
    drop(mover);
    transfer.commit();
    observer.wait_saved();
    let loaded = Store::persisted_at(&path, "/run/a.sock");
    assert_eq!(loaded.tab("source", "tab"), TabFlags::default());
    assert_eq!(loaded.tab("destination", "tab"), TabFlags { unread: true, muted: true });
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn explicit_destination_clear_wins_over_carried_flags() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("attention.json");
    let mut mover = Store::at(Some(path.clone()), "/run/a.sock");
    mover.set_tab("source", "w", TabFlags { muted: true, unread: true });
    let transfer = mover.capture_tab_transfer("source", "w", "destination");
    let mut destination = mover.clone();
    destination.edit_tab("destination", "w", TabEdit::Mute(Some(false)), true);
    transfer.commit();
    mover.wait_saved();
    assert_eq!(Store::persisted_at(&path, "/run/a.sock").tab("destination", "w"), UNREAD);
}

#[test]
fn explicit_flags_changed_during_the_move_survive_source_pruning() {
    let dir = scratch("transfer-flag-edits");
    let path = dir.join("attention.json");
    let mover = Store::at(Some(path.clone()), "/run/a.sock");
    let mut observer = mover.clone();
    let mut stale = mover.clone();
    observer.set_tab("source", "first", MUTED);
    let first = mover.capture_tab_transfer("source", "first", "destination");
    let second = mover.capture_tab_transfer("source", "second", "destination");
    stale.set_tab("source", "first", TabFlags::default());
    observer.set_tab("source", "second", UNREAD);
    observer.keep_tabs("source", &HashSet::new());
    first.commit();
    second.commit();
    observer.wait_saved();
    let loaded = Store::persisted_at(&path, "/run/a.sock");
    assert_eq!(loaded.tab("destination", "first"), TabFlags::default());
    assert_eq!(loaded.tab("destination", "second"), UNREAD);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn flagged_tabs_past_the_cap_go_longest_unchanged_first() {
    let mut a = Attention::default();
    for i in 0..TABS_KEPT + 2 {
        a.set_tab("srv", "s1", &format!("w{i:05}"), MUTED, at(T1) + Duration::from_secs(i as u64));
    }
    a.prune(at(T1));
    let tabs = &a.servers["srv"].sessions["s1"].tabs;
    assert_eq!(tabs.len(), TABS_KEPT);
    assert!(!tabs.contains_key("w00000") && !tabs.contains_key("w00001") && tabs.contains_key("w00002"));
}

#[test]
fn muted_tabs_still_stay_out_of_session_summaries_and_alerts() {
    let mut a = Activity::default();
    // On a session's row, a muted tab's failure doesn't outrank a finish.
    a.load("s2", "b-tests", &status("error", "pytest", T1));
    a.load("s2", "b-docs", &status("done", "mdbook", T2));
    let row = session_mark(&a, "s2", |b| b == "b-tests", |_| None).map(|m| m.block);
    assert_eq!(row.as_deref(), Some("b-docs"));
    assert!(session_mark(&a, "s2", |_| true, |_| None).is_none());
    a.load("s2", "b-work", &json!({"records": [{"state": "working", "updated_at": T2}]}));
    let live: Vec<State> = a.session_headlines_where("s2", |b| b != "b-work").map(|r| r.state).collect();
    assert!(!live.contains(&State::Working), "nor does its spinner");

    // Nor does it alert, however the settings would.
    let settings = crate::settings::Settings::default();
    let loud = crate::notify::decide_activity(&settings, State::Error, crate::notify::ActivityFocus::OutsideRex, false);
    assert!(loud.desktop || loud.sound.is_some(), "{loud:?}");
    let quiet = crate::notify::for_tab(loud.clone(), true);
    assert!(!quiet.in_app_toast && !quiet.desktop && quiet.sound.is_none());
    assert_eq!(crate::notify::for_tab(loud.clone(), false), loud);
    let osc = crate::notify::for_tab(
        crate::notify::decide_terminal(&settings, crate::notify::ActivityFocus::ReceivingWindow, false),
        true,
    );
    assert!(!osc.in_app_toast && !osc.desktop);
}

#[test]
fn unread_stays_through_a_session_switch_and_a_reload_until_the_tab_is_chosen() {
    let dir = scratch("unread");
    let path = dir.join("attention.json");
    let mut s = Store::at(Some(path.clone()), "/run/a.sock");
    let mut hold = UnreadHold::default();
    // Marked while in front: being in front doesn't clear it.
    s.set_tab("s1", "w1", UNREAD);
    hold.hold("w1");
    hold.front(Some("w1"));
    assert!(!hold.clears("w1"));
    // Another session is shown, then the app restarts on it.
    hold.front(Some("x1"));
    s.wait_saved();
    let s = Store::persisted_at(&path, "/run/a.sock");
    assert_eq!(s.tab("s1", "w1"), UNREAD);
    assert_eq!(s.flagged_tabs("s1").filter(|(_, f)| f.unread).count(), 1, "the row of s1 says so");
    // Back in s1, w1 in front again is chosen, so it is looked at.
    let mut hold = UnreadHold::default();
    hold.front(Some("w1"));
    assert!(hold.clears("w1"));
    let _ = fs::remove_dir_all(&dir);
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rex-attention-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn what_was_seen_survives_a_restart_and_servers_and_sessions_keep_apart() {
    let dir = scratch("round-trip");
    let path = dir.join("rex-gui/attention.json");
    let mut here = Store::at(Some(path.clone()), "unix:///run/a.sock");
    let first = at(T1) - Duration::from_secs(3600);
    here.attached_at(first);
    here.see("s1", "b1", at(T1));
    here.see("s1", "b1", at(T1) - Duration::from_secs(5));
    let mut there = Store::at(Some(path.clone()), "https://far.example.ts.net");
    there.see("s1", "b1", at(T2));

    here.wait_saved();
    let again = Store::persisted_at(&path, "/run/a.sock");
    assert_eq!(again.seen("s1", "b1"), Some(at(T1)), "never moves back");
    assert_eq!(again.seen("s2", "b1"), Some(first), "only what came before the first attach");
    assert_eq!(Store::persisted_at(&path, "far.example.ts.net").seen("s1", "b1"), Some(at(T2)));
    let left: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(left.len(), 2, "the record and its lock: {left:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn each_window_adds_to_what_the_file_holds() {
    let dir = scratch("two-windows");
    let path = dir.join("attention.json");
    let mut one = Store::at(Some(path.clone()), "/run/a.sock");
    let mut two = Store::at(Some(path.clone()), "/run/a.sock");
    one.see("s1", "b1", at(T1));
    two.see("s1", "b2", at(T2));
    two.wait_saved();
    let three = Store::persisted_at(&path, "/run/a.sock");
    assert_eq!((three.seen("s1", "b1"), three.seen("s1", "b2")), (Some(at(T1)), Some(at(T2))));
    assert_eq!(two.seen("s1", "b1"), Some(at(T1)), "a write takes up the other window's");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn attention_json_preserves_legacy_outcomes_and_flags_but_not_ambiguous_ongoing_times() {
    let legacy = json!({"servers": {"/run/a.sock": {
        "baseline": nanos(at(T1)),
        "sessions": {"s": {
            "terminals": {"old": {"seen": nanos(at(T2))}},
            "tabs": {"w": {"at": nanos(at(T2)), "muted": true}}
        }}
    }}});
    let mut block_wide = legacy.clone();
    let terminals = &mut block_wide["servers"]["/run/a.sock"]["sessions"]["s"]["terminals"];
    terminals["old"]["blocked_seen"] = json!(nanos(at(T3)));
    terminals["ambiguous"] = json!({"working_seen": nanos(at(T3))});
    let memory = Attention::parse(&block_wide);
    assert_eq!(memory.to_json(), legacy);

    let mut mixed = block_wide;
    let terminals = &mut mixed["servers"]["/run/a.sock"]["sessions"]["s"]["terminals"];
    terminals["old"]["ongoing"] = json!({"child": {"blocked_seen": "invalid", "working_seen": nanos(at(T3))}});
    let memory = Attention::parse(&mixed);
    let saved = memory.to_json();
    let terminals = &saved["servers"]["/run/a.sock"]["sessions"]["s"]["terminals"];
    assert_eq!(terminals["old"]["ongoing"], json!({"child": {"working_seen": nanos(at(T3))}}));
    assert_eq!(Attention::parse(&saved), memory);
}

#[test]
fn ongoing_acknowledgements_survive_reload_without_using_the_outcome_baseline() {
    let dir = scratch("ongoing-reload");
    let path = dir.join("attention.json");
    let mut s = Store::at(Some(path.clone()), "unix:///run/a.sock");
    assert!(!path.exists(), "fresh reads must not establish a baseline");
    let blocked = OngoingSeen { blocked_seen: Some(at(T1)), working_seen: None };
    let working = OngoingSeen { blocked_seen: None, working_seen: Some(at(T2)) };
    s.attached_at(at(T3));
    s.see_ongoing([("s", "b1", "", blocked), ("s", "b1", "job", working), ("s", "empty", "", OngoingSeen::default())]);

    s.wait_saved();
    let next = Store::persisted_at(&path, "/run/a.sock");
    assert_eq!(next.ongoing_seen("s", "b1", ""), blocked);
    assert_eq!(next.ongoing_seen("s", "b1", "job"), working);
    assert_eq!(next.ongoing_seen("s", "b1", "unknown"), OngoingSeen::default());
    assert_eq!(next.ongoing_seen("s", "b2", "job"), OngoingSeen::default());
    assert_eq!(next.ongoing_seen("other", "b1", ""), OngoingSeen::default());
    assert_eq!(next.seen("s", "b1"), Some(at(T3)), "outcome baseline still applies");
    let terminals = &next.memory.servers["/run/a.sock"].sessions["s"].terminals;
    assert!(!terminals.contains_key("empty"));
    let other = Store::persisted_at(&path, "/run/b.sock");
    assert_eq!(other.ongoing_seen("s", "b1", ""), OngoingSeen::default());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ongoing_updates_merge_with_the_latest_file_without_reviving_old_flags() {
    let dir = scratch("ongoing-merge");
    let path = dir.join("attention.json");
    let open = || Store::at(Some(path.clone()), "/run/a.sock");
    let mut one = open();
    one.set_tab("s", "w", MUTED);
    let mut two = open();
    assert_eq!(two.tab("s", "w"), MUTED);

    one.see("s", "b", at(T1));
    one.see_ongoing([("s", "b", "job", OngoingSeen { blocked_seen: Some(at(T3)), working_seen: None })]);
    one.set_tab("s", "w", TabFlags::default());
    two.see_ongoing([("s", "b", "job", OngoingSeen { blocked_seen: Some(at(T1)), working_seen: Some(at(T2)) })]);

    one.wait_saved();
    for store in [two, Store::persisted_at(&path, "/run/a.sock")] {
        assert_eq!(
            store.ongoing_seen("s", "b", "job"),
            OngoingSeen { blocked_seen: Some(at(T3)), working_seen: Some(at(T2)) }
        );
        assert_eq!(store.seen("s", "b"), Some(at(T1)));
        assert_eq!(store.tab("s", "w"), TabFlags::default());
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gone_sessions_and_terminals_are_forgotten() {
    let mut s = Store::at(None, "/run/a.sock");
    s.see("s1", "b1", at(T1));
    s.see("s1", "b2", at(T1));
    let blocked = OngoingSeen { blocked_seen: Some(at(T2)), working_seen: None };
    s.see_ongoing([
        ("s1", "b1", "", blocked),
        ("s1", "b2", "", blocked),
        ("s1", "b3", "job", blocked),
        ("s2", "b1", "", blocked),
    ]);
    assert_eq!(s.seen("s1", "b3"), None, "an ongoing watermark is not an outcome watermark");
    s.keep_sessions(&HashSet::from(["s1"]));
    assert_eq!(s.ongoing_seen("s2", "b1", ""), OngoingSeen::default());
    s.keep_terminals("s1", &HashSet::from(["b2"]));
    assert_eq!((s.seen("s1", "b1"), s.seen("s1", "b2")), (None, Some(at(T1))));
    assert_eq!(s.ongoing_seen("s1", "b1", ""), OngoingSeen::default());
    assert_eq!(s.ongoing_seen("s1", "b2", ""), blocked);
    assert_eq!(s.ongoing_seen("s1", "b3", "job"), OngoingSeen::default());
}

#[test]
fn old_servers_and_the_longest_seen_past_the_cap_are_pruned() {
    let now = at(T3);
    let mut a = Attention::default();
    a.see_ongoing("old", "s1", "b1", "", OngoingSeen { blocked_seen: None, working_seen: Some(at(T1)) });
    a.servers.get_mut("old").unwrap().used = Some(now - UNUSED_KEPT - Duration::from_secs(1));
    a.see("new", "s1", "b1", at(T1));
    a.servers.get_mut("new").unwrap().used = Some(now);
    for i in 0..TERMINALS_KEPT + 3 {
        let block = format!("b{i:05}");
        let time = at(T1) + Duration::from_secs(i as u64 + 1);
        if i % 2 == 0 {
            a.see_ongoing("new", "s2", &block, "", OngoingSeen { blocked_seen: Some(time), working_seen: None });
        } else {
            a.see("new", "s2", &block, time);
        }
    }
    let mixed = format!("b{:05}", TERMINALS_KEPT + 2);
    a.see("new", "s2", &mixed, at(T1));
    a.prune(now);
    assert!(!a.servers.contains_key("old"));
    let new = &a.servers["new"];
    assert_eq!(new.sessions.values().map(|m| m.terminals.len()).sum::<usize>(), TERMINALS_KEPT);
    assert!(!new.sessions.contains_key("s1"), "the longest seen went first, and its empty session with it");
    assert!(!new.sessions["s2"].terminals.contains_key("b00000"));
    assert_eq!(new.sessions["s2"].terminals[&mixed].seen, Some(at(T1)), "its newer blocked time keeps it");
}

#[test]
fn ongoing_records_past_the_cap_go_longest_seen_first() {
    let mut a = Attention::default();
    for i in 0..=ONGOING_RECORDS_KEPT {
        let seen = OngoingSeen { blocked_seen: Some(at(T1) + Duration::from_secs(i as u64)), working_seen: None };
        a.see_ongoing("srv", "s", "b", &format!("job-{i}"), seen);
    }
    a.prune(at(T1));
    let records = &a.servers["srv"].sessions["s"].terminals["b"].ongoing;
    assert_eq!(records.len(), ONGOING_RECORDS_KEPT);
    assert!(!records.contains_key("job-0") && records.contains_key("job-1"));
}

#[test]
fn sidebar_cache_reuses_unchanged_file_and_sees_atomic_replacement() {
    let dir = scratch("sidebar-cache");
    let path = dir.join("attention.json");
    let mut cache = disk::MemoryCache::default();
    let mut writer = Store::at(Some(path.clone()), "/run/a.sock");
    writer.set_tab("s", "w", UNREAD);
    writer.wait_saved();
    let first = cache.refresh(&path).unwrap().unwrap();
    assert!(cache.refresh(&path).unwrap().is_none());
    assert_eq!(first.tab("/run/a.sock", "s", "w"), UNREAD);
    writer.set_tab("s", "w", MUTED);
    writer.wait_saved();
    let second = cache.refresh(&path).unwrap().unwrap();
    assert_eq!(second.tab("/run/a.sock", "s", "w"), MUTED);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn malformed_shapes_and_types_are_checked() {
    let dir = scratch("garbage");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("attention.json");
    for text in [
        "",
        "not json",
        "[1]",
        r#"{"servers": 3}"#,
        r#"{"servers": {"a": {"sessions": {"s": {"terminals": {"b": {"seen": "x"}}}}}}}"#,
    ] {
        fs::write(&path, text).unwrap();
        let result = disk::update_at(&path, |a| a.see("/run/a.sock", "s", "b", at(T1)));
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData, "{text:?}");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
    let _ = fs::remove_dir_all(&dir);
}
