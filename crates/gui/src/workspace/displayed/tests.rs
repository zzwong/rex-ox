use serde_json::json;

use super::*;
use crate::workspace::{ShownLease, switching::SwitchState};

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
        let landing = display.begin_switch(destination.into());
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
        let switches = SwitchState::default();
        let attached = switches.recovered_view(2, true, false, false, lease, read.is_some()).unwrap();
        if attached {
            display.confirm_direct(2);
        }
        assert_eq!(
            read.is_some_and(|revision| install(&mut display, view(Some("shown"), revision), &sidebar)),
            admitted
        );
        assert_eq!(display.last_direct_epoch(), direct);
        assert_eq!(display.view_floor(), floor);
        assert_eq!(display.snapshot().revision(), floor);
    }
}
