//! Unit tests for switch targets and queue transitions used by Workspace.

use super::{
    DestroyedSuccessor, Displayed, SessionCompletion, SessionTarget, SwitchReply, SwitchState, TabAfterSwitch,
    TabChoice, TabTarget, same_exact_target, session, tab_choice,
};
use serde_json::json;

#[::core::prelude::v1::test]
fn ordinary_session_switch_waits_for_the_announced_view() {
    let mut state = SwitchState::default();
    let seq = state.begin_session(1).unwrap();
    let sessions = session::SessionList::default();
    let sidebar = crate::sidebar::SidebarState::default();
    let mut displayed = Displayed::default();
    displayed.announce("destination", 8);
    let reply = |revision| json!({"session_id": "destination", "revision": revision});
    let mut complete = |view: &serde_json::Value| {
        state.complete_session(
            SwitchReply { seq, connection: 1, live: true, navigation: 1, session: "destination", view, exact: None },
            &sessions,
            &sidebar,
            &displayed,
        )
    };
    assert!(matches!(complete(&reply(7)), SessionCompletion::ReadAgain));
    assert!(matches!(complete(&reply(8)), SessionCompletion::Install));
}

#[::core::prelude::v1::test]
fn an_attach_superseded_by_destruction_does_not_read_again() {
    let mut state = SwitchState::default();
    let mut displayed = Displayed::default();
    let bootstrap = displayed.begin_bootstrap("shown".into(), 1);
    displayed.finish_bootstrap(bootstrap, || {});
    assert!(displayed.mark_destroyed("shown"));
    displayed.begin_same_id_attach("shown", 1);
    let seq = state.begin_session(1).unwrap();
    assert!(displayed.mark_destroyed("shown"));
    displayed.announce("shown", 8);
    let view = json!({"session_id": "shown", "revision": 7});
    assert!(matches!(
        state.complete_session(
            SwitchReply { seq, connection: 1, live: true, navigation: 1, session: "shown", view: &view, exact: None },
            &session::SessionList::default(),
            &crate::sidebar::SidebarState::default(),
            &displayed,
        ),
        SessionCompletion::Superseded
    ));
    assert!(state.attempt.is_none());
}

#[::core::prelude::v1::test]
fn only_identical_exact_host_targets_are_duplicates() {
    use session::HostTarget::*;
    let session = |id: &str, label: &str| ExactSession { id: id.into(), label: label.into() };
    let tab =
        |id: &str, window: &str, label: &str| ExactTab { id: id.into(), label: label.into(), window: window.into() };
    assert!(same_exact_target(&session("s", "before"), &session("s", "after")));
    assert!(same_exact_target(&tab("s", "w", "before"), &tab("s", "w", "after")));
    assert!(!same_exact_target(&session("s", "before"), &tab("s", "w", "after")));
    assert!(!same_exact_target(&tab("s", "w", "before"), &tab("s", "other", "after")));
    assert!(!same_exact_target(&tab("s", "w", "before"), &tab("other", "w", "after")));
    assert!(!same_exact_target(&Default, &Default));
    assert!(!same_exact_target(&CreateSession(None), &CreateSession(None)));
}

#[::core::prelude::v1::test]
fn tab_target_resolves_only_against_the_switched_view() {
    let view = json!({"windows": [{"window_id": "new-first"}, {"window_id": "new-second"}]});
    assert_eq!(TabTarget::Number(2).resolve(&view), Some("new-second"));
    assert_eq!(TabTarget::Id("new-second".into()).resolve(&view), Some("new-second"));
    assert_eq!(TabTarget::Id("outgoing-tab".into()).resolve(&view), None);
    assert_eq!(TabTarget::Number(3).resolve(&view), None);
}

#[::core::prelude::v1::test]
fn tab_choices_wait_only_on_positions() {
    let view = json!({"windows": [{"window_id": "old-first"}, {"window_id": "old-second"}]});
    assert_eq!(tab_choice(&TabTarget::Number(2), true, &view), TabChoice::Defer);
    assert_eq!(tab_choice(&TabTarget::Number(2), false, &view), TabChoice::Focus("old-second".into()));
    // A picked tab is an explicit choice even while a switch is in flight.
    assert_eq!(tab_choice(&TabTarget::Id("old-second".into()), true, &view), TabChoice::Focus("old-second".into()));
    // An ID from the outgoing session is not resolved against the new view.
    assert_eq!(tab_choice(&TabTarget::Id("outgoing".into()), true, &view), TabChoice::Ignore);
}

#[::core::prelude::v1::test]
fn last_tab_resolves_to_the_views_last_window() {
    let view = json!({"windows": [{"window_id": "first"}, {"window_id": "last"}]});
    assert_eq!(TabTarget::Last.resolve(&view), Some("last"));
    assert_eq!(TabTarget::Last.resolve(&json!({"windows": []})), None);
}

#[::core::prelude::v1::test]
fn last_tab_waits_for_the_destination() {
    let outgoing = json!({"windows": [{"window_id": "old-last"}]});
    let destination = json!({"windows": [{"window_id": "new-first"}, {"window_id": "new-last"}]});
    let tab = TabTarget::Last;
    assert_eq!(tab_choice(&tab, true, &outgoing), TabChoice::Defer);
    let mut queue = SwitchState::default();
    queue.defer_tab(tab);
    let TabAfterSwitch::Focus(tab) = queue.settle(true, "s1", false).tab else {
        panic!("the held tab should be focused after the switch");
    };
    assert_eq!(tab_choice(&tab, false, &destination), TabChoice::Focus("new-last".into()));
}

#[::core::prelude::v1::test]
fn an_explicit_selection_clears_the_queue_and_the_held_tab() {
    let mut queue = SwitchState::default();
    queue.queue("s1".into(), SessionTarget::Show(None));
    queue.defer_tab(TabTarget::Number(2));
    queue.choose();
    assert!(queue.next.is_none() && queue.tab.is_none());
}

#[::core::prelude::v1::test]
fn a_settled_switch_focuses_the_tab_it_held_for_the_destination() {
    let mut queue = SwitchState::default();
    queue.defer_tab(TabTarget::Number(2));
    let step = queue.settle(true, "s1", false);
    assert!(step.next.is_none());
    assert!(step.destination_shown);
    assert_eq!(step.tab, TabAfterSwitch::Focus(TabTarget::Number(2)));
}

#[::core::prelude::v1::test]
fn a_failed_switch_without_a_queue_stays_where_it_is() {
    let mut queue = SwitchState::default();
    queue.defer_tab(TabTarget::Number(2));
    let step = queue.settle(false, "s0", false);
    assert!(step.next.is_none());
    assert!(!step.destination_shown);
    assert_eq!(step.tab, TabAfterSwitch::Drop);
}

#[::core::prelude::v1::test]
fn a_queued_switch_holds_the_tab_for_the_final_destination() {
    let mut queue = SwitchState::default();
    queue.queue("s2".into(), SessionTarget::Show(None));
    queue.defer_tab(TabTarget::Number(2));
    let step = queue.settle(true, "s1", false);
    assert_eq!(step.next, Some(("s2".into(), SessionTarget::Show(None))));
    assert!(!step.destination_shown);
    assert_eq!(step.tab, TabAfterSwitch::Hold(TabTarget::Number(2)));
    queue.tab = Some(TabTarget::Number(2));
    let step = queue.settle(true, "s2", false);
    assert!(step.next.is_none() && step.destination_shown);
    assert_eq!(step.tab, TabAfterSwitch::Focus(TabTarget::Number(2)));
}

#[::core::prelude::v1::test]
fn an_already_shown_queued_destination_takes_the_tab() {
    let mut queue = SwitchState::default();
    queue.queue("s1".into(), SessionTarget::Show(None));
    queue.defer_tab(TabTarget::Number(2));
    let step = queue.settle(false, "s1", false);
    assert_eq!(step.next, Some(("s1".into(), SessionTarget::Show(None))));
    assert!(step.destination_shown);
    assert_eq!(step.tab, TabAfterSwitch::Focus(TabTarget::Number(2)));
}

#[::core::prelude::v1::test]
fn restored_inventory_can_supersede_only_its_own_successor_attempt() {
    let mut switches = SwitchState::default();
    let mut displayed = Displayed::default();
    let landing = displayed.begin_bootstrap("shown".into(), 1);
    displayed.finish_bootstrap(landing, || {});
    assert!(displayed.mark_destroyed("shown"));
    assert_eq!(
        switches.next_after_destroy("shown", Some("successor")),
        Some(DestroyedSuccessor::Switch("successor".into()))
    );
    let successor = switches.begin_session(1).unwrap();
    switches.record_handover_attempt();
    let mut superseded = 0;
    assert_eq!(
        switches.inventory_restore(&displayed, 1, || superseded += 1),
        Some(("shown".into(), SessionTarget::Restored))
    );
    assert_eq!(superseded, 1);
    assert_eq!(switches.fail_session(successor, true, 1, Some("successor".into()), None), None);

    let explicit = switches.begin_session(2).unwrap();
    assert_eq!(switches.inventory_restore(&displayed, 1, || panic!("explicit switch was superseded")), None);
    assert_eq!(switches.attempt, Some(explicit));
}

#[::core::prelude::v1::test]
fn successor_attempts_are_bounded_and_back_does_not_reset_replacement_creation() {
    let mut switches = SwitchState::default();
    for id in ["next", "other", "last"] {
        assert_eq!(switches.next_after_destroy("shown", Some(id)), Some(DestroyedSuccessor::Switch(id.into())));
        assert_eq!(switches.next_after_destroy("shown", Some(id)), None);
    }
    assert_eq!(switches.next_after_destroy("shown", Some("fourth")), None);
    assert_eq!(switches.next_after_destroy("shown", None), None);
    switches.reconnect();
    assert_eq!(switches.next_after_destroy("shown", None), Some(DestroyedSuccessor::Create));
    switches.reconnect();
    assert_eq!(switches.next_after_destroy("shown", None), None);
    assert_eq!(switches.next_after_destroy("shown", Some("next")), Some(DestroyedSuccessor::Switch("next".into())));
}

#[::core::prelude::v1::test]
fn switch_notice_expires_only_its_own_action() {
    use crate::workspace::tests::with_test_clipboard_workspace;
    use std::time::Duration;

    with_test_clipboard_workspace(module_path!(), "switch_notice_expires_only_its_own_action", |handle, app| {
        let show = |app: &mut gpui_kit::TestApp, active: bool| {
            app.update(|cx| {
                handle
                    .update(cx, |ws, _, cx| {
                        let seq = ws.switches.begin_session(ws.navigation).unwrap();
                        ws.switches.cancel_session();
                        ws.report_switch("Session switch cancelled");
                        let notice = active.then_some((seq, "Session switch cancelled"));
                        assert_eq!(ws.switch_result_notice(active, cx), notice);
                        assert_eq!(ws.switches.notices.timer.is_some(), active);
                        assert_eq!(ws.switch_result_notice(true, cx), notice);
                        notice
                    })
                    .unwrap()
            })
        };
        let read = |app: &mut gpui_kit::TestApp| {
            app.update(|cx| handle.update(cx, |ws, _, cx| ws.switch_result_notice(true, cx)).unwrap())
        };
        assert_eq!(show(app, false), None);
        let first = show(app, true);
        app.run_until_parked();
        app.advance_clock(Duration::from_secs(2));
        let second = show(app, true);
        assert_ne!(first, second);
        app.run_until_parked();
        app.advance_clock(Duration::from_secs(2));
        assert_eq!(read(app), second);
        app.advance_clock(Duration::from_secs(2));
        assert_eq!(read(app), None);
    });
}

#[::core::prelude::v1::test]
fn a_successor_waits_until_a_cancelled_attach_worker_settles() {
    let mut switches = SwitchState::default();
    let attempt = switches.begin_session(1).unwrap();
    switches.destination = Some("next".into());
    assert_eq!(switches.next_after_destroy("shown", Some("next")), None);
    switches.cancel_session();
    assert_eq!(switches.next_after_destroy("shown", Some("next")), None);
    assert!(switches.settle_retired_attach(attempt, Some("next"), false));
    assert_eq!(switches.next_after_destroy("shown", Some("next")), Some(DestroyedSuccessor::Switch("next".into())));
}

#[::core::prelude::v1::test]
fn a_question_cannot_reannounce_a_switch_failure() {
    use crate::workspace::{Toast, tests::with_test_workspace};

    let name = "a_question_cannot_reannounce_a_switch_failure";
    with_test_workspace(module_path!(), name, |handle, app| {
        handle
            .update(app, |ws, _, cx| {
                let seq = ws.switches.begin_session(ws.navigation).unwrap();
                ws.switches.destination = Some("destination".into());
                ws.switches.attempt = None;
                ws.finish_session_switch_failed(Some("private failure".into()));
                let status = Some((seq, "Session switch failed"));
                assert_eq!(ws.switch_result_notice(true, cx), status);
                ws.question_notices.toast = Some(Toast::message("Allow questions from Lab", false));
                assert_eq!(ws.switch_result_notice(true, cx), status);
                ws.dismiss_toast(cx);
                assert!(ws.question_notices.toast.is_none());
                assert!(ws.toast.as_ref().unwrap().accessible_message.is_none());
                assert_eq!(ws.switch_result_notice(true, cx), status);
                assert!(ws.switches.notices.pending.is_empty());
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn replacing_a_delayed_failure_does_not_drop_its_announcement() {
    use super::SWITCH_SPEECH_GAP;
    use crate::workspace::tests::with_test_workspace;

    let name = "replacing_a_delayed_failure_does_not_drop_its_announcement";
    with_test_workspace(module_path!(), name, |handle, app| {
        handle
            .update(app, |ws, _, cx| {
                let now = cx.background_executor().now();
                let first = ws.switches.begin_session(ws.navigation).unwrap();
                ws.switches.destination = Some("destination".into());
                ws.switches.attempt = None;
                ws.switches.notices.after = Some(now + SWITCH_SPEECH_GAP);
                ws.finish_session_switch_failed(Some("private failure".into()));
                assert_eq!(ws.switch_result_notice(true, cx), None);
                assert!(ws.switches.notices.timer.is_some());
                ws.toast("replacement", false);
                let second = ws.switches.begin_session(ws.navigation).unwrap();
                ws.switches.cancel_session();
                ws.report_switch("Session switch cancelled");
                let notices = &mut ws.switches.notices;
                assert_eq!(notices.advance(now), SWITCH_SPEECH_GAP);
                assert_eq!(notices.shown, None);
                assert_eq!(notices.advance(now + SWITCH_SPEECH_GAP), SWITCH_SPEECH_GAP);
                assert_eq!(notices.shown, Some((first, "Session switch failed")));
                notices.advance(now + 2 * SWITCH_SPEECH_GAP);
                assert_eq!(notices.shown, Some((second, "Session switch cancelled")));
                assert!(notices.pending.is_empty());
            })
            .unwrap();
    });
}
