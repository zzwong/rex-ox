//! Unit tests for switch targets and queue transitions used by Workspace.

use super::{
    SessionCompletion, SessionTarget, SwitchReply, SwitchState, TabAfterSwitch, TabChoice, TabTarget,
    same_exact_target, session, tab_choice,
};
use serde_json::json;

#[::core::prelude::v1::test]
fn ordinary_session_switch_waits_for_the_announced_view() {
    let mut state = SwitchState::default();
    let seq = state.begin_session(1).unwrap();
    let sessions = session::SessionList::default();
    let sidebar = crate::sidebar::SidebarState::default();
    let mut announced = rex_core::view::Announced::default();
    announced.note("destination", 8);
    let reply = |revision| json!({"session_id": "destination", "revision": revision});
    let mut complete = |view: &serde_json::Value| {
        state.complete_session(
            SwitchReply { seq, live: true, navigation: 1, session: "destination", view, exact: None },
            &sessions,
            &sidebar,
            &announced,
        )
    };
    assert!(matches!(complete(&reply(7)), SessionCompletion::ReadAgain));
    assert!(matches!(complete(&reply(8)), SessionCompletion::Install));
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
