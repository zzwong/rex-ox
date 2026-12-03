use rex_core::control::ProbeError;

use super::super::{
    HostSnapshot, HostState, build_entries, first_selection, picker_host_state, resolve_selection, step_selection,
    tests::{entry, host, summary},
};
use super::*;

#[::core::prelude::v1::test]
fn grouped_and_filtered_offline_rows_keep_their_number_and_arrow_selection() {
    let local_sessions = [entry("logs", "release logs")];
    let studio_sessions = [entry("logs", "my logs")];
    let sessions = [entry("logs", "Logs")];
    let live = HostState::Loaded { sessions: &sessions, refreshing: false };
    let loading = picker_host_state(HostState::Loading, Some(live.clone()), false);
    let offline = HostState::OfflineWithSessions { error: ProbeError::TimedOut, sessions: &sessions };
    let mut hosts = [
        host("local", "This Computer", true, HostState::Loaded { sessions: &local_sessions, refreshing: false }),
        host("builder", "Builder", false, live.clone()),
        host("studio", "Studio", false, HostState::Loaded { sessions: &studio_sessions, refreshing: false }),
    ];
    let key = |digit: &str| Keystroke { key: digit.into(), key_char: None, modifiers: SESSION_MODIFIERS };
    let builder = SelectionKey::Session { host_canonical: "builder".into(), id: "logs".into() };
    let studio = SelectionKey::Session { host_canonical: "studio".into(), id: "logs".into() };
    for query in ["", "logs"] {
        hosts[1].state = live.clone();
        let mut shortcuts = SessionShortcuts::default();
        let rows = build_entries(&hosts, query);
        if !query.is_empty() {
            assert_eq!(first_selection(&rows, query), resolve_selection(&rows, &builder));
        }
        shortcuts.note_drawn(shortcut_bindings(&rows));
        shortcuts.advance_frame();
        assert_eq!(shortcuts.dispatch(&key("2")), NumberedKey::Select(&builder));

        hosts[1].state = offline.clone();
        let rows = build_entries(&hosts, query);
        let numbered: Vec<_> = session_shortcuts(&rows).collect();
        let [(local, "1"), (remote, "2"), (other, "3")] = numbered[..] else {
            panic!("expected three numbered sessions for {query:?}: {numbered:?}");
        };
        assert!(matches!(rows[local], Entry::Session { offline: false, .. }));
        assert!(matches!(rows[remote], Entry::Session { offline: true, .. }));
        assert!(matches!(rows[other], Entry::Session { offline: false, .. }));
        assert_eq!(rows[remote].selection_key(), Some(builder.clone()));
        assert_eq!(step_selection(&rows, Some(local), 1, false), Some(remote));
        assert!(resolve_selection(&rows, &SelectionKey::RetryHost("builder".into())).is_some());
        if !query.is_empty() {
            // The exact cached hit scores highest, but the best live hit is the default.
            assert_eq!(first_selection(&rows, query), Some(other));
        }

        shortcuts.note_drawn(shortcut_bindings(&rows));
        assert_eq!(shortcuts.dispatch(&key("2")), NumberedKey::WaitingForFrame);
        shortcuts.advance_frame();
        assert_eq!(shortcuts.dispatch(&key("2")), NumberedKey::Disabled);
        assert!(matches!(shortcuts.dispatch(&key("1")), NumberedKey::Select(_)));
        assert_eq!(shortcuts.dispatch(&key("3")), NumberedKey::Select(&studio));

        for state in [loading.clone(), live.clone()] {
            hosts[1].state = state;
            let rows = build_entries(&hosts, query);
            let remote = resolve_selection(&rows, &builder).unwrap();
            assert!(matches!(rows[remote], Entry::Session { offline: false, .. }));
            shortcuts.note_drawn(shortcut_bindings(&rows));
            assert_eq!(shortcuts.dispatch(&key("3")), NumberedKey::Select(&studio));
            shortcuts.advance_frame();
            assert_eq!(shortcuts.dispatch(&key("2")), NumberedKey::Select(&builder));
        }
    }
}

#[::core::prelude::v1::test]
fn key_dispatch_waits_for_a_frame_when_a_probe_changes_a_digit() {
    let local = [entry("1", "local shell")];
    let first = [entry("2", "first shell")];
    let second = [entry("3", "second shell")];
    let mut hosts = [
        host("local", "This Computer", true, HostState::Loaded { sessions: &local, refreshing: false }),
        host("first", "First Host", false, HostState::Loading),
        host("second", "Second Host", false, HostState::Loaded { sessions: &second, refreshing: false }),
    ];
    let mut shortcuts = SessionShortcuts::default();
    let original = shortcut_bindings(&build_entries(&hosts, ""));
    shortcuts.note_drawn(original.clone());
    shortcuts.advance_frame();
    let key = |digit: &str| Keystroke { key: digit.to_owned(), key_char: None, modifiers: SESSION_MODIFIERS };
    let second_key = SelectionKey::Session { host_canonical: "second".into(), id: "3".into() };
    let first_key = SelectionKey::Session { host_canonical: "first".into(), id: "2".into() };
    assert_eq!(shortcuts.dispatch(&key("2")), NumberedKey::Select(&second_key));

    hosts[1].state = HostState::Loaded { sessions: &first, refreshing: false };
    let updated = shortcut_bindings(&build_entries(&hosts, ""));
    shortcuts.note_drawn(updated.clone());
    assert!(matches!(shortcuts.dispatch(&key("1")), NumberedKey::Select(_)));
    assert_eq!(shortcuts.dispatch(&key("2")), NumberedKey::WaitingForFrame);
    assert_eq!(shortcuts.dispatch(&key("3")), NumberedKey::WaitingForFrame);
    assert_eq!(shortcuts.dispatch(&key("4")), NumberedKey::Unbound);

    // Returning to the original map does not prove it was the last one presented.
    shortcuts.note_drawn(original);
    assert_eq!(shortcuts.dispatch(&key("2")), NumberedKey::WaitingForFrame);
    assert_eq!(shortcuts.dispatch(&key("3")), NumberedKey::WaitingForFrame);
    shortcuts.note_drawn(updated);
    shortcuts.advance_frame();
    assert_eq!(shortcuts.dispatch(&key("2")), NumberedKey::Select(&first_key));
    assert_eq!(shortcuts.dispatch(&key("3")), NumberedKey::Select(&second_key));
}

#[::core::prelude::v1::test]
fn shortcuts_follow_session_order_across_groups_and_filtered_ranking() {
    let local = [entry("1", "my deploy pipeline"), entry("2", "docs")];
    let remote = [entry("3", "my deploy release"), entry("4", "deploy"), entry("5", "Deploy"), entry("6", "frontend")];
    let hosts = [
        host("local", "This Computer", true, HostState::Loaded { sessions: &local, refreshing: false }),
        host("staging", "Staging", false, HostState::Failed(ProbeError::TimedOut)),
        host("pause", "Paused Host", false, HostState::Paused),
        host("studio", "Studio", false, HostState::Loaded { sessions: &remote, refreshing: false }),
    ];
    let grouped = build_entries(&hosts, "");
    assert_eq!(
        session_shortcuts(&grouped).collect::<Vec<_>>(),
        [(1, "1"), (2, "2"), (8, "3"), (9, "4"), (10, "5"), (11, "6")]
    );

    let filtered = build_entries(&hosts, "deploy");
    assert_eq!(session_shortcuts(&filtered).collect::<Vec<_>>(), [(1, "1"), (3, "2"), (4, "3"), (5, "4")]);
    assert_eq!(
        summary(&filtered),
        [
            "== This Computer ==",
            "my deploy pipeline",
            "== Studio ==",
            "deploy",
            "Deploy",
            "my deploy release",
            "---",
            "New Session"
        ]
    );
    assert_eq!(first_selection(&filtered, "deploy"), Some(3));
    let mut key = Keystroke { key: "1".into(), key_char: None, modifiers: SESSION_MODIFIERS };
    let mut shortcuts = SessionShortcuts::default();
    assert_eq!(session_shortcut_hint(&key.key), "Ctrl+1");
    shortcuts.note_drawn(shortcut_bindings(&grouped));
    shortcuts.advance_frame();
    let previously_visible = grouped[1].selection_key().unwrap();
    assert_eq!(shortcuts.dispatch(&key), NumberedKey::Select(&previously_visible));
    assert_eq!(resolve_selection(&filtered, &previously_visible), Some(1));
    assert_eq!(resolve_selection(&build_entries(&hosts, "frontend"), &previously_visible), None);
    shortcuts.note_drawn(shortcut_bindings(&filtered));
    shortcuts.advance_frame();
    assert_eq!(shortcuts.dispatch(&key), NumberedKey::Select(&previously_visible));
    key.key = "2".into();
    assert_eq!(shortcuts.dispatch(&key), NumberedKey::Select(&filtered[3].selection_key().unwrap()));
    for modifiers in [
        Modifiers::default(),
        Modifiers { shift: true, ..SESSION_MODIFIERS },
        Modifiers { alt: true, ..SESSION_MODIFIERS },
        Modifiers { platform: true, ..SESSION_MODIFIERS },
        Modifiers { function: true, ..SESSION_MODIFIERS },
    ] {
        key.modifiers = modifiers;
        assert_eq!(shortcuts.dispatch(&key), NumberedKey::Unbound);
    }
    let many: Vec<_> = (1..=10).map(|n| entry(&n.to_string(), "session")).collect();
    let rows = build_entries(
        &[host("local", "This Computer", true, HostState::Loaded { sessions: &many, refreshing: false })],
        "",
    );
    assert_eq!(session_shortcuts(&rows).count(), 9);
    assert_eq!(session_shortcuts(&rows).last(), Some((8, "9")));
}

#[::core::prelude::v1::test]
fn session_numbers_are_flat_across_hosts_filtered_and_stop_at_nine() {
    let local_s = [entry("1", "alpha"), entry("2", "beta")];
    let remote_s = [entry("3", "gamma")];
    let hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        host("studio", "Studio", false, HostState::Loaded { sessions: &remote_s, refreshing: false }),
    ];

    // Host headers do not take a number, and the count carries on past them.
    let rows = build_entries(&hosts, "");
    assert_eq!(session_shortcuts(&rows).collect::<Vec<_>>(), [(1, "1"), (2, "2"), (4, "3")]);

    // A filter drops empty groups and renumbers the remaining sessions from 1.
    let filtered = build_entries(&hosts, "gam");
    assert_eq!(summary(&filtered), ["== Studio ==", "gamma", "---", "New Session"]);
    assert_eq!(session_shortcuts(&filtered).collect::<Vec<_>>(), [(1, "1")]);
    assert_eq!(first_selection(&filtered, "gam"), Some(1));

    let many: Vec<_> = (1..=10).map(|n| entry(&n.to_string(), "session")).collect();
    let rows = build_entries(
        &[host("local", "This Computer", true, HostState::Loaded { sessions: &many, refreshing: false })],
        "",
    );
    assert_eq!(session_shortcuts(&rows).collect::<Vec<_>>(), (0..9).map(|i| (i, SESSION_KEYS[i])).collect::<Vec<_>>());
}
