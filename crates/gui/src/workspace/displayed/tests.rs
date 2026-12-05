use serde_json::json;

use super::*;

fn view(id: Option<&str>, revision: u64) -> Value {
    let mut view = json!({"revision": revision, "windows": []});
    if let Some(id) = id {
        view["session_id"] = json!(id);
    }
    view
}

fn install(display: &mut Displayed, incoming: Value, sidebar: &SidebarState) -> bool {
    let Some(admitted) = display.admit(incoming, sidebar) else { return false };
    display.install(admitted, |_| {});
    true
}

#[test]
fn bootstrap_and_admission_do_not_turn_pixels_into_proof() {
    let mut display = Displayed::default();
    let mut sidebar = SidebarState::default();
    let opening = display.view_progress();
    let bootstrap = display.begin_bootstrap("shown".into(), 1);
    assert_eq!(display.last_direct_epoch(), 1);
    assert_eq!(display.shown_id(), "");
    assert!(opening.same_channel(&display.view_progress()));
    display.finish_bootstrap(bootstrap, || assert!(!opening.has_changed().unwrap()));
    let progress = display.view_progress();
    assert_eq!(display.shown_id(), "shown");
    assert!(!opening.same_channel(&progress));
    assert!(opening.has_changed().is_err());
    assert!(install(&mut display, view(None, 4), &sidebar));

    sidebar.note_tab_transfer("shown", 5);
    display.announce("shown", 7);
    for (id, revision, admitted) in [
        (Some("other"), 9, false),
        (None, 4, false),
        (None, 5, true),
        (Some("shown"), 5, true),
        (Some("shown"), 3, false),
    ] {
        let previous = display.snapshot().raw().clone();
        let incoming = view(id, revision);
        assert_eq!(install(&mut display, json!({"view": incoming}), &sidebar), admitted);
        assert_eq!(display.snapshot().raw(), if admitted { &incoming } else { &previous });
        assert_eq!(display.shown_id(), "shown");
        assert_eq!(display.last_direct_epoch(), 1);
        assert_eq!(*progress.borrow(), display.view_floor());
        assert!(display.announcements().newer_than("shown", display.view_floor()));
    }
}

#[test]
fn back_rebinds_progress_and_only_fresh_resets_admission() {
    let mut display = Displayed::default();
    let bootstrap = display.begin_bootstrap("shown".into(), 1);
    display.finish_bootstrap(bootstrap, || {});
    let old = view(Some("shown"), 7);
    assert!(install(&mut display, old.clone(), &SidebarState::default()));
    display.announce("shown", 8);
    for continuous in [true, false] {
        let previous = display.view_progress();
        display.on_accepted_back(continuous);
        if !continuous {
            display.reset_fresh_client_admission();
        }
        let current = display.view_progress();
        let floor = if continuous { 7 } else { 0 };
        assert!(!previous.same_channel(&current));
        assert!(previous.has_changed().is_err());
        assert_eq!(*current.borrow(), floor);
        assert_eq!(display.view_floor(), floor);
        assert_eq!(display.last_direct_epoch(), 1);
        assert_eq!(display.shown_id(), "shown");
        assert_eq!(display.snapshot().raw(), &old);
        assert_eq!(display.announcements().newer_than("shown", floor), continuous);
    }
}

#[test]
fn same_id_switch_keeps_progress_and_cross_id_switch_rebinds_it() {
    let mut display = Displayed::default();
    let sidebar = SidebarState::default();
    let bootstrap = display.begin_bootstrap("shown".into(), 1);
    display.finish_bootstrap(bootstrap, || {});
    let old = view(Some("shown"), 4);
    assert!(install(&mut display, old.clone(), &sidebar));
    for (destination, direct, same_channel, seed) in [("shown", 2, true, 4), ("destination", 3, false, 0)] {
        let progress = display.view_progress();
        let landing = display.begin_switch(destination.into(), direct).unwrap();
        let switch = display.show_switch(landing);
        assert_eq!(display.shown_id(), destination);
        assert_eq!(display.last_direct_epoch(), direct - 1);
        display.confirm_switch(switch, direct);
        display.reset_switch_admission();
        assert!(!install(&mut display, view(Some("wrong"), 9), &sidebar));
        assert_eq!(display.last_direct_epoch(), direct);
        assert_eq!(display.view_floor(), 0);
        assert_eq!(display.snapshot().raw(), &old);
        assert_eq!(progress.same_channel(&display.view_progress()), same_channel);
        assert_eq!(*display.view_progress().borrow(), seed);
    }
    assert!(install(&mut display, view(Some("destination"), 1), &sidebar));
    assert_eq!(*display.view_progress().borrow(), 1);
}

#[test]
fn recovery_proof_and_view_admission_have_independent_outcomes() {
    let sidebar = SidebarState::default();
    for (lease, read, admitted, direct, floor) in [
        (ShownLease::Unanswered, Some(5), true, 1, 5),
        (ShownLease::NeedsAttach, None, false, 1, 4),
        (ShownLease::Confirmed, None, false, 2, 4),
        (ShownLease::Confirmed, Some(3), false, 2, 4),
        (ShownLease::Confirmed, Some(5), true, 2, 5),
    ] {
        let mut display = Displayed::default();
        let bootstrap = display.begin_bootstrap("shown".into(), 1);
        display.finish_bootstrap(bootstrap, || {});
        assert!(install(&mut display, view(Some("shown"), 4), &sidebar));
        display.on_accepted_back(true);
        assert_eq!(
            display.recover_current(2, false, lease, read.is_some()),
            Ok(if lease == ShownLease::Confirmed { RecoveredDisplay::Attached } else { RecoveredDisplay::Unconfirmed }),
        );
        assert_eq!(
            read.is_some_and(|revision| install(&mut display, view(Some("shown"), revision), &sidebar)),
            admitted
        );
        assert_eq!(display.last_direct_epoch(), direct);
        assert_eq!(display.view_floor(), floor);
        assert_eq!(display.snapshot().revision(), floor);
    }
}

fn inventory(ids: &[&str]) -> session::SessionList {
    let mut list = session::SessionList::default();
    let entries = ids.iter().map(|id| session::SessionEntry { id: (*id).into(), label: (*id).into() }).collect();
    assert!(list.load(entries, 1, list.epoch()));
    list
}

fn attached_display() -> Displayed {
    let mut display = Displayed::default();
    let bootstrap = display.begin_bootstrap("shown".into(), 1);
    display.finish_bootstrap(bootstrap, || {});
    display
}

#[test]
fn missing_inventory_probes_only_once_and_keeps_the_last_list_position() {
    let mut display = attached_display();
    assert!(matches!(display.observe_inventory(&inventory(&["before", "shown", "after"])), ShownInventory::Listed));
    let missing = inventory(&["before", "after"]);
    assert!(matches!(display.observe_inventory(&missing), ShownInventory::Missing));
    assert_eq!(display.begin_missing_probe(&missing, true), None);
    assert_eq!(display.begin_missing_probe(&missing, false).as_deref(), Some("shown"));
    for (id, current) in [("shown", false), ("other", true)] {
        assert_eq!(display.resolve_missing_probe(id, current, true, false), None);
        assert_eq!(display.begin_missing_probe(&missing, false), None);
    }
    assert!(!display.was_destroyed());
    assert_eq!(display.resolve_missing_probe("shown", true, true, false), Some(true));
    assert!(display.was_destroyed());
    assert_eq!(display.successor(&missing), Some("after"));
}

#[test]
fn a_probe_can_finish_but_not_destroy_the_session_landed_after_it_started() {
    let mut display = attached_display();
    let missing = inventory(&[]);
    assert_eq!(display.begin_missing_probe(&missing, false).as_deref(), Some("shown"));
    let landing = display.begin_switch("next".into(), 1).unwrap();
    let switch = display.show_switch(landing);
    display.confirm_switch(switch, 1);
    assert_eq!(display.resolve_missing_probe("shown", true, true, false), None);
    assert!(!display.was_destroyed());
    assert_eq!(display.shown_id(), "next");
    assert_eq!(display.begin_missing_probe(&missing, false).as_deref(), Some("next"));
    assert_eq!(display.resolve_missing_probe("shown", true, true, false), None);
    assert_eq!(display.begin_missing_probe(&missing, false), None);
    display.retire_probe_on_back();
    assert_eq!(display.begin_missing_probe(&missing, false).as_deref(), Some("next"));
}

#[test]
fn the_same_inventory_id_and_readable_view_do_not_restore_a_destroyed_attachment() {
    let mut display = attached_display();
    let sidebar = SidebarState::default();
    assert!(install(&mut display, view(Some("shown"), 4), &sidebar));
    let missing = inventory(&[]);
    assert_eq!(display.begin_missing_probe(&missing, false).as_deref(), Some("shown"));
    assert!(display.mark_destroyed("shown"));
    assert!(matches!(display.observe_inventory(&inventory(&["shown"])), ShownInventory::ListedAfterDestroy));
    assert_eq!(display.resolve_missing_probe("shown", true, true, false), None);
    assert!(install(&mut display, view(Some("shown"), 5), &sidebar));
    assert!(display.begin_switch("shown".into(), 1).is_none());
    assert_eq!(display.recover_current(2, true, ShownLease::Confirmed, true), Err(RecoveryRejected::Superseded));
    display.begin_same_id_attach("shown", 1);
    assert_eq!(display.restore_on_back(2), (true, false));
    for (restoring, lease, view_ok) in [
        (true, ShownLease::NeedsAttach, true),
        (true, ShownLease::Unanswered, true),
        (true, ShownLease::Confirmed, false),
        (false, ShownLease::Confirmed, true),
    ] {
        assert_eq!(display.recover_current(2, restoring, lease, view_ok), Err(RecoveryRejected::Unavailable));
        assert!(display.was_destroyed());
        assert_eq!(display.last_direct_epoch(), 1);
    }
    assert_eq!(display.recover_current(2, true, ShownLease::Confirmed, true), Ok(RecoveredDisplay::Restored));
    assert!(!display.was_destroyed());
    assert_eq!(display.last_direct_epoch(), 2);
    assert_eq!(display.view_floor(), 5);
}

#[test]
fn only_a_new_attach_can_recover_after_a_second_destroy() {
    let mut display = attached_display();
    assert!(display.mark_destroyed("shown"));
    display.begin_same_id_attach("shown", 1);
    assert!(display.blocks_inventory_restore(1));
    assert_eq!(display.restore_on_back(2), (true, false));
    assert_eq!(display.recover_current(1, true, ShownLease::Confirmed, true), Err(RecoveryRejected::Superseded));

    assert!(display.mark_destroyed("shown"));
    assert_eq!(display.recover_current(2, true, ShownLease::Confirmed, true), Err(RecoveryRejected::Superseded));
    assert!(display.begin_switch("shown".into(), 1).is_none());
    assert!(display.blocks_inventory_restore(2));
    assert_eq!(display.restore_on_back(3), (false, true));
    assert!(display.was_destroyed());
    assert_eq!(display.last_direct_epoch(), 1);

    display.begin_same_id_attach("shown", 3);
    let landing = display.begin_switch("shown".into(), 3).unwrap();
    let shown = display.show_switch(landing);
    display.confirm_switch(shown, 3);
    assert!(!display.blocks_tab_pick());
    assert_eq!(display.last_direct_epoch(), 3);
}
