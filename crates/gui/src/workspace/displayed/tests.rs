use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::json;
use tokio::io::AsyncWriteExt as _;
use tokio_tungstenite::tungstenite::Message;

use crate::attachments::Attachments;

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
    let mut control = ControlState::opening("/lab/display.sock".into());
    let _ = control.begin_bootstrap(1);
    for continuous in [true, false] {
        let previous = display.view_progress();
        let fresh = display.begin_back(control.replay_test_back(continuous));
        let current = display.view_progress();
        let floor = if continuous { 7 } else { 0 };
        assert!(!previous.same_channel(&current));
        assert!(previous.has_changed().is_err());
        assert_eq!(*current.borrow(), floor);
        assert_eq!(display.view_floor(), 7, "the floor stays through the old UI cleanup");
        assert!(display.announcements().newer_than("shown", 7));
        assert_eq!(fresh.is_none(), continuous);
        if let Some(fresh) = fresh {
            display.finish_fresh_back(fresh);
        }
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
        let previous_floor = display.view_floor();
        let progress = display.view_progress();
        let landing = display.begin_switch(destination.into(), direct).unwrap();
        let switch = display.show_switch(landing);
        assert_eq!(display.shown_id(), destination);
        assert_eq!(display.last_direct_epoch(), direct - 1);
        let confirmed = display.confirm_switch(switch, direct);
        assert_eq!(display.last_direct_epoch(), direct);
        assert_eq!(display.view_floor(), previous_floor, "confirming the attachment does not reset admission yet");
        display.finish_switch(confirmed);
        assert!(!install(&mut display, view(Some("wrong"), 9), &sidebar));
        assert_eq!(display.view_floor(), 0);
        assert_eq!(display.snapshot().raw(), &old);
        assert_eq!(progress.same_channel(&display.view_progress()), same_channel);
        assert_eq!(*display.view_progress().borrow(), seed);
    }
    assert!(install(&mut display, view(Some("destination"), 1), &sidebar));
    assert_eq!(*display.view_progress().borrow(), 1);
}

#[test]
fn theme_confirmation_requires_a_current_check_for_the_live_shown_attachment() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (ctl, mut events, mut peer) = rt.block_on(crate::workspace::tests::test_control_peer());
    let connection = ctl.connection();
    let mut control = ControlState::opening("/lab/display.sock".into());
    let bootstrap = control.begin_bootstrap(connection);
    control.install(bootstrap, ctl.clone());
    let sidebar = SidebarState::default();
    for (epoch, session, destroyed, checking, retry, reply, live, send, confirmed) in [
        (connection + 1, "shown", false, true, false, false, true, false, false),
        (connection, "other", false, true, false, true, true, false, false),
        (connection, "shown", true, true, false, true, true, false, false),
        (connection, "shown", false, false, false, true, true, false, false),
        (connection, "shown", false, true, false, false, true, false, false),
        (connection, "shown", false, true, true, false, true, true, false),
        (connection, "shown", false, true, false, true, true, true, true),
        (connection, "shown", false, true, true, true, false, false, false),
    ] {
        let gate = Attachments::new(ctl.clone(), connection, if reply { session } else { "elsewhere" }.into());
        let check = rt.block_on(async {
            let answer = async {
                if !reply {
                    return;
                }
                let request = peer.next().await.unwrap().unwrap().into_text().unwrap();
                let request: Value = serde_json::from_str(&request).unwrap();
                assert_eq!(request["method"], "session.view");
                assert_eq!(request["payload"]["session_id"], session);
                let response =
                    json!({"type":"response", "id":request["id"], "seq":2, "payload":view(Some(session), 3)});
                peer.send(Message::text(response.to_string())).await.unwrap();
            };
            tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(gate.confirm_shown(epoch, session.into()), answer).0
            })
            .await
            .unwrap()
        });
        assert_eq!(check.succeeded(), reply);
        if !live {
            // The GUI has yet to handle Lost, but this queued result already belongs to a down socket.
            rt.block_on(async {
                peer.get_mut().shutdown().await.unwrap();
                let lost = tokio::time::timeout(Duration::from_secs(5), events.recv()).await.unwrap();
                assert!(matches!(lost, Some(rex_core::control::Event::Lost(_))));
            });
            assert_eq!(control.accepted_epoch(), epoch);
            assert!(!ctl.is_up());
        }
        let mut display = Displayed::default();
        let landing = display.begin_bootstrap("shown".into(), 0);
        display.finish_bootstrap(landing, || {});
        assert!(install(&mut display, view(Some("shown"), 4), &sidebar));
        if destroyed {
            assert!(display.mark_destroyed("shown"));
        }
        let mut delivery =
            if checking { ThemeDelivery::Checking { requested_again: retry } } else { ThemeDelivery::Suspended };
        let accepted = display.confirm_theme_check(&control, &mut delivery, check);
        assert_eq!(accepted.is_some(), send);
        assert_eq!(display.last_direct_epoch(), if confirmed { connection } else { 0 });
        assert_eq!(display.was_destroyed(), destroyed);
        match (checking, live && epoch == connection && session == "shown" && !destroyed, confirmed) {
            (false, _, _) => assert!(matches!(delivery, ThemeDelivery::Suspended)),
            (true, false, _) => {
                assert!(matches!(delivery, ThemeDelivery::Checking { requested_again } if requested_again == retry))
            }
            (true, true, false) => assert!(matches!(delivery, ThemeDelivery::Unanswered)),
            (true, true, true) => {
                assert!(matches!(delivery, ThemeDelivery::Attached(_)));
                let stale = accepted.unwrap().into_view().unwrap();
                assert!(!install(&mut display, stale, &sidebar));
                assert_eq!(display.last_direct_epoch(), connection);
            }
        }
        assert_eq!(display.snapshot().revision(), 4);
    }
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
        let mut control = ControlState::opening("/lab/display.sock".into());
        let _ = control.begin_bootstrap(1);
        assert!(display.begin_back(control.replay_test_back(true)).is_none());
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
fn a_second_view_before_a_local_draw_only_keeps_the_confirmed_focus() {
    let mut display = attached_display();
    assert!(display.painted(Some("left".into())).is_none());
    assert!(display.fence_changed_focus(Some("right"), true));
    assert!(!display.fence_changed_focus(Some("right"), false));
    assert!(display.painted(Some("right".into())).is_none());
    assert!(!display.awaiting_view_paint());

    assert!(display.fence_changed_focus(Some("left"), true));
    assert!(!display.fence_changed_focus(Some("other"), false));
    assert!(display.painted(Some("other".into())).is_some());
    assert!(display.awaiting_view_paint());
}

#[test]
fn a_completed_focus_frame_cannot_clear_a_newer_refresh() {
    let mut display = attached_display();
    assert!(display.painted(Some("left".into())).is_none());
    assert!(display.fence_changed_focus(Some("right"), false));
    let frame = display.painted(Some("right".into())).unwrap();
    assert_eq!(display.refreshing_painted_focus(), None);
    display.announce("shown", 2);
    let _read = display.begin_refresh().unwrap();
    display.finish_focus_frame(frame);
    assert!(display.painted(Some("right".into())).is_none());
    assert!(display.awaiting_view_paint());

    assert!(install(&mut display, view(Some("shown"), 2), &SidebarState::default()));
    assert!(display.painted(Some("right".into())).is_none());
    assert!(!display.awaiting_view_paint());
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
    let confirmed = display.confirm_switch(switch, 1);
    display.finish_switch(confirmed);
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
    let confirmed = display.confirm_switch(shown, 3);
    display.finish_switch(confirmed);
    assert!(!display.blocks_tab_pick());
    assert_eq!(display.last_direct_epoch(), 3);
}
