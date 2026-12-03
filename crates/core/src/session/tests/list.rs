//! Exercises session-list tracking with snapshots and events supplied by the tests.

use super::*;

fn ids(l: &SessionList) -> Vec<&str> {
    l.entries.iter().map(|s| s.id.as_str()).collect()
}

fn created(id: &str) -> Value {
    json!({"type": "session_created", "payload": {"session": {"session_id": id, "label": id}}})
}

#[test]
fn session_list_follows_events_after_its_snapshot() {
    let mut l = SessionList::default();
    // An event from before the snapshot is in it; one from after isn't.
    assert!(!l.apply(1, &created("a")));
    assert!(!l.apply(3, &created("c")));
    assert!(l.load(vec![entry("a"), entry("b")], 2, 0));
    assert_eq!(ids(&l), ["a", "b", "c"]);

    assert!(l.apply(4, &json!({"type": "session_moved", "payload": {"session_id": "c", "before_session_id": "a"}})));
    assert_eq!(ids(&l), ["c", "a", "b"]);
    assert!(l.apply(5, &json!({"type": "session_moved", "payload": {"session_id": "c"}})));
    assert_eq!(ids(&l), ["a", "b", "c"]);

    let renamed = json!({"type": "session_event", "payload": {"session_id": "b",
        "event": {"type": "session_label_changed", "payload": {"label": "build"}}}});
    assert!(l.apply(6, &renamed));
    assert_eq!(l.entries[1].label, "build");
    assert!(l.apply(7, &json!({"type": "session_destroyed", "payload": {"session_id": "a"}})));
    assert_eq!(ids(&l), ["b", "c"]);
    // Seen already, and other sessions' events, change nothing.
    assert!(!l.apply(7, &created("z")));
    assert!(!l.apply(
        8,
        &json!({"type": "session_event", "payload": {"session_id": "b",
        "event": {"type": "session_view_changed", "payload": {"revision": 9}}}})
    ));
}

#[test]
fn session_list_uses_the_label_supplied_by_the_server() {
    let mut list = SessionList::default();
    list.load(vec![entry("here"), entry("other")], 1, 0);
    let changed = |id: &str, payload| {
        json!({"type": "session_event", "payload": {"session_id": id,
            "event": {"type": "session_label_changed", "payload": payload}}})
    };
    assert!(!list.apply(2, &changed("other", json!({}))));
    assert_eq!(list.entries[1].label, "other");
    assert!(!list.apply(3, &changed("gone", json!({"label": "sunlit-canyon"}))));
    assert!(list.apply(4, &changed("other", json!({"label": "sunlit-canyon"}))));
    assert_eq!(list.entries[0].label, "here");
    assert_eq!(list.entries[1].label, "sunlit-canyon");
}

#[test]
fn an_older_snapshot_loses_to_events_and_a_reset_takes_any() {
    let mut l = SessionList::default();
    l.load(vec![entry("a")], 4, 0);
    l.apply(6, &created("b"));
    assert!(!l.load(vec![entry("a")], 5, 0));
    assert_eq!(ids(&l), ["a", "b"]);
    assert!(l.load(vec![entry("a"), entry("b"), entry("c")], 6, 0));
    l.reset();
    assert!(!l.apply(1, &created("d")));
    assert!(l.load(vec![entry("a")], 0, 1));
    assert_eq!(ids(&l), ["a", "d"]);
}

#[test]
fn a_snapshot_from_before_a_reconnect_is_dropped() {
    let mut l = SessionList::default();
    let old = l.epoch();
    l.load(vec![entry("a")], 40, old);
    l.reset();
    // Read on the old connection, answered after the reset: its seq
    // would make every event on the new connection look old.
    assert!(!l.load(vec![entry("a"), entry("b")], 90, old));
    assert!(!l.is_loaded());
    assert!(l.load(vec![entry("a")], 2, l.epoch()));
    assert!(l.apply(3, &created("c")));
    assert_eq!(ids(&l), ["a", "c"]);
}

#[test]
fn the_shown_session_is_lost_only_when_a_current_list_lacks_it() {
    let mut l = SessionList::default();
    // Nothing to go on before the first snapshot.
    assert!(!l.lost("b", false));
    l.load(vec![entry("a"), entry("b")], 1, 0);
    assert!(!l.lost("b", false));
    l.apply(2, &json!({"type": "session_destroyed", "payload": {"session_id": "b"}}));
    assert!(l.lost("b", false));
    // A switch in flight leaves it anyway.
    assert!(!l.lost("b", true));
    // A destroy that came in before the snapshot after a reconnect waits
    // for it.
    l.reset();
    l.apply(1, &json!({"type": "session_destroyed", "payload": {"session_id": "a"}}));
    assert!(!l.lost("a", false));
    l.load(vec![entry("a"), entry("c")], 0, l.epoch());
    assert!(l.lost("a", false));
    assert!(!l.lost("", false));
}

#[test]
fn the_successor_is_whichever_took_the_place() {
    let mut l = SessionList::default();
    l.load(vec![entry("a"), entry("b"), entry("c")], 1, 0);
    let at = l.position("b").unwrap();
    // The snapshot may already lack it, so its place is remembered
    // from before.
    l.load(vec![entry("a"), entry("c")], 2, 0);
    assert_eq!(l.successor(at).unwrap().id, "c");
    let at = l.position("c").unwrap();
    l.load(vec![entry("a")], 3, 0);
    assert_eq!(l.successor(at).unwrap().id, "a");
    l.load(vec![], 4, 0);
    assert!(l.successor(0).is_none());
}
