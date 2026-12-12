use super::*;
use crate::switcher::{
    session_shortcuts,
    tests::{entry, host, summary},
};

#[::core::prelude::v1::test]
fn picker_keeps_a_good_list_and_prefers_the_active_reader() {
    let sessions = [SessionEntry { id: "logs".into(), label: "Logs".into() }];
    let held = HostState::Loaded { sessions: &sessions, refreshing: false };
    let empty = HostState::Loaded { sessions: &[], refreshing: false };
    let failed = HostState::Failed(ProbeError::TimedOut);
    let offline = HostState::OfflineWithSessions { error: ProbeError::TimedOut, sessions: &sessions };
    assert_eq!(picker_host_state(failed.clone(), Some(held.clone()), false), offline);
    assert_eq!(picker_host_state(held.clone(), Some(failed), true), offline);
    assert_eq!(picker_host_state(empty.clone(), Some(held.clone()), false), empty);
    assert_eq!(picker_host_state(empty.clone(), Some(held.clone()), true), held);
}

#[::core::prelude::v1::test]
fn single_host_empty_query_and_filtering_match_parity() {
    let s = [entry("a", "lunar-basin"), entry("b", "still-atoll"), entry("c", "")];
    let mut h = host("local", "This Computer", true, HostState::Loaded { sessions: &s, refreshing: false });
    h.current_session = Some("b");

    let r = build_entries(std::slice::from_ref(&h), "");
    assert_eq!(
        summary(&r),
        ["lunar-basin", "still-atoll", "untitled", "---", "New Session", "---", "Add Remote Host…"]
    );
    assert_eq!(first_selection(&r, ""), Some(1));

    let r = build_entries(std::slice::from_ref(&h), "atoll");
    assert_eq!(summary(&r), ["still-atoll", "---", "New Session"]);
    assert_eq!(first_selection(&r, "atoll"), Some(0));

    let r = build_entries(&[h], "Still-Atoll");
    assert_eq!(summary(&r), ["still-atoll", "---", "New Session"]);
}

#[::core::prelude::v1::test]
fn multi_host_groups_by_host_and_keeps_duplicates_unambiguous() {
    let local_s = [entry("1", "api"), entry("2", "docs")];
    let studio_s = [entry("10", "api"), entry("11", "frontend")];
    let hosts = [
        HostSnapshot {
            current_session: Some("10"),
            settings_index: Some(1),
            ..host("studio", "Studio", true, HostState::Loaded { sessions: &studio_s, refreshing: false })
        },
        host("local", "This Computer", false, HostState::Loaded { sessions: &local_s, refreshing: false }),
        HostSnapshot {
            settings_index: Some(0),
            ..host("staging", "Staging", false, HostState::Failed(ProbeError::ConnectionRefused))
        },
    ];

    let r = build_entries(&hosts, "");
    assert_eq!(
        summary(&r),
        [
            "== This Computer ==",
            "api",
            "docs",
            "== Staging (Offline) ==",
            "RETRY: Connection refused",
            "== Studio ==",
            "api",
            "frontend",
            "---",
            "New Session",
            "---",
            "Add Remote Host…",
        ]
    );
    // Same-named "api" rows carry distinct canonical host + session IDs.
    let apis: Vec<_> = r
        .iter()
        .filter_map(|e| match e {
            Entry::Session { host_canonical, id, label, .. } if label == "api" => {
                Some((host_canonical.as_str(), id.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(apis, [("local", "1"), ("studio", "10")]);
    assert_eq!(first_selection(&r, ""), Some(6));
    assert_eq!(r[9].selection_key(), Some(SelectionKey::NewSession { host_canonical: "studio".into() }));

    let tied = build_entries(&hosts, "api");
    assert_eq!(summary(&tied), ["== This Computer ==", "api", "== Studio ==", "api", "---", "New Session"]);
    assert_eq!(first_selection(&tied, "api"), Some(1));
}

#[::core::prelude::v1::test]
fn search_matches_session_names_not_host_names_with_isolated_retry() {
    let local_s = [entry("1", "api"), entry("2", "docs")];
    let studio_s = [entry("10", "api"), entry("11", "frontend")];
    let hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        host("studio", "Studio", false, HostState::Loaded { sessions: &studio_s, refreshing: false }),
        host("staging", "Staging", false, HostState::Failed(ProbeError::TimedOut)),
    ];

    let r = build_entries(&hosts, "api");
    assert_eq!(summary(&r), ["== This Computer ==", "api", "== Studio ==", "api", "---", "New Session"]);
    assert!(matches!(&r[3], Entry::Session { label_matches, .. } if label_matches == &[0, 1, 2]));

    // A host's name neither lists its sessions nor adds rows for it.
    for query in ["studio api", "Studio", "Switch to Studio", "stag"] {
        assert_eq!(summary(&build_entries(&hosts, query)), [format!("New Session “{query}”")]);
    }
}

#[::core::prelude::v1::test]
fn disconnected_current_host_does_not_offer_create_or_new_session() {
    let mut hosts = [
        host("local", "This Computer", true, HostState::Disconnected("Reconnecting…")),
        host("studio", "Studio", false, HostState::Loading),
    ];
    let r = build_entries(&hosts, "");
    assert_eq!(
        summary(&r),
        ["== This Computer (Reconnecting…) ==", "== Studio (Loading…) ==", "---", "Add Remote Host…"]
    );
    let mut selected = None;
    seed_selection(&r, "", &mut selected);
    assert_eq!(selected, None, "nothing is chosen while every host is loading");
    assert_eq!(step_selection(&r, None, 1, true), Some(3), "the arrow keys still reach it");
    assert_eq!(step_selection(&r, Some(3), 1, true), Some(3));
    assert_eq!(summary(&build_entries(&hosts, "work")), ["[No matching sessions]"]);
    // Host status rows stay in the unfiltered list, not in results for a host's name.
    assert_eq!(summary(&build_entries(&hosts, "stud")), ["[No matching sessions]"]);

    hosts[1].state = HostState::Failed(ProbeError::TimedOut);
    assert_eq!(summary(&build_entries(&hosts, "stud")), ["[No matching sessions]"]);
    assert_eq!(summary(&build_entries(&hosts, "studio:work")), ["[Studio: Offline]"]);

    let remote = [entry("10", "deploy")];
    hosts[1].state = HostState::Loaded { sessions: &remote, refreshing: false };
    let r = build_entries(&hosts, "");
    seed_selection(&r, "", &mut selected);
    let i = resolve_selection(&r, selected.as_ref().unwrap()).unwrap();
    assert!(matches!(&r[i], Entry::Session { id, .. } if id == "10"));

    for state in [HostState::Loading, HostState::Paused] {
        hosts[0].state = state;
        assert_eq!(summary(&build_entries(&hosts, "this")), ["[No matching sessions]"]);
        assert_eq!(summary(&build_entries(&hosts, "work")), ["[No matching sessions]"]);
    }
}

#[::core::prelude::v1::test]
fn navigation_reaches_online_headers_and_keeps_selection_by_identity() {
    let local_s = [entry("1", "api")];
    let studio_s = [entry("10", "deploy"), entry("11", "web")];
    let mut hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        host("studio", "Studio", false, HostState::Loading),
        host("lab", "Lab", false, HostState::Loaded { sessions: &[], refreshing: true }),
    ];
    let r = build_entries(&hosts, "");
    let current = first_selection(&r, "");
    assert_eq!(current, Some(1));
    assert_eq!(step_selection(&r, current, -1, true), Some(0));
    assert_eq!(step_selection(&r, current, 1, true), Some(3));
    assert_eq!(step_selection(&r, Some(3), 1, true), Some(5));
    assert_eq!(step_selection(&r, Some(5), 1, true), Some(7));
    assert_eq!(step_selection(&r, Some(7), 1, false), Some(7));
    assert_eq!(step_selection(&r, Some(7), 1, true), Some(0));

    let lab = SelectionKey::HeaderNewSession("lab".into());
    let footer = SelectionKey::NewSession { host_canonical: "local".into() };
    assert_eq!(r[3].selection_key(), Some(lab.clone()));
    assert_eq!(r[5].selection_key(), Some(footer.clone()));
    assert_ne!(r[0].selection_key(), r[5].selection_key());
    hosts[1].state = HostState::Loaded { sessions: &studio_s, refreshing: false };
    let updated = build_entries(&hosts, "");
    assert_eq!(resolve_selection(&updated, &lab), Some(5));
    assert_eq!(resolve_selection(&updated, &footer), Some(7));
    assert_eq!(resolve_selection(&updated, &SelectionKey::AddRemoteHost), Some(9));

    hosts[2].state = HostState::Failed(ProbeError::TimedOut);
    let offline = build_entries(&hosts, "");
    assert_eq!(resolve_selection(&offline, &lab), None);
    assert_eq!(step_selection(&offline, Some(4), 1, true), Some(6));
    assert!(matches!(offline[6], Entry::RetryHost { .. }));
    hosts[2] = host("spare", "Spare", false, HostState::Loaded { sessions: &[], refreshing: false });
    let replaced = build_entries(&hosts, "");
    assert!(replaced[5].is_selectable());
    assert_eq!(resolve_selection(&replaced, &lab), None);
    assert_eq!(step_selection(&replaced, None, 1, true), Some(0));
    assert_eq!(step_selection(&replaced, None, -1, true), Some(9));
}

#[::core::prelude::v1::test]
fn first_probe_results_seed_selection_without_retargeting_a_lost_selection() {
    let mut hosts = [
        host("local", "This Computer", true, HostState::Disconnected("Reconnecting…")),
        host("studio", "Studio", false, HostState::Loading),
    ];
    let mut key = None;
    seed_selection(&build_entries(&hosts, "deploy"), "deploy", &mut key);
    assert_eq!(key, None);

    let sessions = [entry("10", "deploy")];
    hosts[1].state = HostState::Loaded { sessions: &sessions, refreshing: false };
    let entries = build_entries(&hosts, "deploy");
    seed_selection(&entries, "deploy", &mut key);
    assert_eq!(key, Some(SelectionKey::Session { host_canonical: "studio".into(), id: "10".into() }));

    let lost = key.clone();
    hosts[1].state = HostState::Failed(ProbeError::TimedOut);
    let entries = build_entries(&hosts, "deploy");
    seed_selection(&entries, "deploy", &mut key);
    assert_eq!(key, lost);
    assert_eq!(resolve_selection(&entries, &key.unwrap()), None);
}

#[::core::prelude::v1::test]
fn duplicate_host_names_disambiguate_without_addresses() {
    assert_eq!(disambiguate_host_names(["Box", "Studio", "box"]), vec!["Box", "Studio", "box (2)"]);
}

#[::core::prelude::v1::test]
fn a_disconnected_hosts_header_reconnects_it() {
    let local_s = [entry("1", "api")];
    let mut remote = host("lab", "Lab", false, HostState::Disconnected("Not connected"));
    remote.disconnected = true;
    let hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        remote,
    ];
    let r = build_entries(&hosts, "");
    let header = r
        .iter()
        .find(|e| matches!(e, Entry::HostHeader { host_canonical, .. } if host_canonical == "lab"))
        .expect("the disconnected host keeps its header");
    assert!(matches!(header, Entry::HostHeader { reconnect: true, online: false, .. }));
    assert!(header.is_selectable(), "Enter must reach the header");
    assert_eq!(header.selection_key(), Some(SelectionKey::ReconnectHost("lab".into())));
    assert_eq!(
        resolve_selection(&r, &SelectionKey::ReconnectHost("lab".into())),
        r.iter().position(
            |e| matches!(e, Entry::HostHeader { host_canonical, reconnect: true, .. } if host_canonical == "lab")
        )
    );

    // A host that is offline without being disconnected offers Retry instead.
    let mut offline = host("build", "Build", false, HostState::Failed(ProbeError::TimedOut));
    offline.disconnected = false;
    let hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        offline,
    ];
    let r = build_entries(&hosts, "");
    assert!(r.iter().all(|e| !matches!(e, Entry::HostHeader { reconnect: true, .. })));
    assert!(r.iter().any(|e| matches!(e, Entry::RetryHost { .. })));
}

#[::core::prelude::v1::test]
fn empty_remote_host_has_one_new_session_target_in_its_header() {
    let local_s = [entry("1", "api")];
    let hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        host("lab", "Lab", false, HostState::Loaded { sessions: &[], refreshing: false }),
    ];

    let r = build_entries(&hosts, "");
    assert_eq!(
        summary(&r),
        ["== This Computer ==", "api", "== Lab ==", "---", "New Session", "---", "Add Remote Host…",]
    );
    assert!(matches!(
        &r[2],
        Entry::HostHeader { host_canonical, online: true, is_current_host: false, .. } if host_canonical == "lab"
    ));
}

#[::core::prelude::v1::test]
fn explicit_remote_create_queries_target_named_host_without_hijacking_enter() {
    let local_s = [entry("1", "api")];
    let studio_s = [entry("10", "api"), entry("11", "frontend")];
    let hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        host("studio", "Studio", false, HostState::Loaded { sessions: &studio_s, refreshing: false }),
        host("studio2", "Studio (2)", false, HostState::Loaded { sessions: &[], refreshing: false }),
        host("staging", "Staging", false, HostState::Failed(ProbeError::TimedOut)),
    ];

    for q in ["studio: deploy", "studio:deploy", "deploy on studio", "deploy on STUDIO"] {
        let r = build_entries(&hosts, q);
        assert!(
            matches!(
                &r[0],
                Entry::Create { host_canonical, is_current_host: false, query, .. }
                    if host_canonical == "studio" && query == "deploy"
            ),
            "query {q:?} produced {:?}",
            summary(&r)
        );
        assert_eq!(summary(&r), ["+deploy@Studio", "New@Studio", "New Session"]);
        assert_eq!(first_selection(&r, q), Some(0), "query {q:?} should select Create at index 0");
    }

    // Without "on" or a colon, a host's name is part of the session name.
    for q in ["studio deploy", "studio/deploy"] {
        assert_eq!(summary(&build_entries(&hosts, q)), [format!("New Session “{q}”")]);
    }

    // Longest exact host prefix wins for disambiguated host names like `Studio (2)`.
    let r = build_entries(&hosts, "Studio (2): canary");
    assert!(matches!(
        &r[0],
        Entry::Create { host_canonical, is_current_host: false, query, .. }
            if host_canonical == "studio2" && query == "canary"
    ));

    // A qualified name that already exists on the host offers no duplicate Create and
    // lists no session, since session rows match the whole query. It says the name is
    // taken, and Enter has nothing to do rather than create an unnamed session.
    for (q, name) in [("api on studio", "api"), ("Studio: API", "API")] {
        let r = build_entries(&hosts, q);
        assert_eq!(summary(&r), [format!("[Studio already has “{name}”]"), "New@Studio".into(), "New Session".into()]);
        assert_eq!(first_selection(&r, q), None, "query {q:?}");
    }
    let r = build_entries(&hosts, "This Computer: api");
    assert_eq!(summary(&r), ["[This Computer already has “api”]", "New Session"]);
    assert_eq!(first_selection(&r, "This Computer: api"), None);

    let r = build_entries(&hosts, "This Computer:deploy");
    assert_eq!(summary(&r), ["+deploy@This Computer", "New Session"]);
    assert_eq!(first_selection(&r, "This Computer:deploy"), Some(0));

    let cleared = build_entries(&hosts, "");
    assert_eq!(first_selection(&cleared, ""), Some(1));
    assert!(matches!(cleared.last(), Some(Entry::AddRemoteHost)));
    assert_eq!(session_shortcuts(&cleared).collect::<Vec<_>>(), [(1, "1"), (3, "2"), (4, "3")]);
}

#[::core::prelude::v1::test]
fn qualified_create_keeps_literal_matches_but_waits_for_the_target() {
    let local = [entry("1", "deploy on Build"), entry("2", "Build: deploy")];
    let cached = [entry("3", "logs on Build")];
    let mut hosts = [
        host("local", "This Computer", true, HostState::Loaded { sessions: &local, refreshing: false }),
        host("build", "Build", false, HostState::Loading),
    ];
    for (state, status) in [
        (HostState::Loading, "Loading…"),
        (HostState::Failed(ProbeError::TimedOut), "Offline"),
        (HostState::OfflineWithSessions { error: ProbeError::TimedOut, sessions: &cached }, "Offline"),
        (HostState::Paused, "Paused"),
        (HostState::Disconnected("Not connected"), "Not connected"),
    ] {
        hosts[1].disconnected = matches!(state, HostState::Disconnected(_));
        hosts[1].state = state;
        let header = format!("[Build: {status}]");
        for query in ["deploy on Build", "Build: deploy"] {
            let rows = build_entries(&hosts, query);
            assert_eq!(summary(&rows), ["== This Computer ==", query, &header]);
            assert_eq!(first_selection(&rows, query), Some(1), "query {query:?}");
        }
        for query in ["test on Build", "Build: test"] {
            let rows = build_entries(&hosts, query);
            assert_eq!(summary(&rows), [header.as_str()], "query {query:?}");
            assert_eq!(first_selection(&rows, query), None, "query {query:?}");
            assert_eq!(step_selection(&rows, None, 1, true), None);
            assert_eq!(rows[0].selection_key(), None);
        }
    }
}

#[::core::prelude::v1::test]
fn qualified_create_lists_a_cached_match_under_one_header_without_selecting_it() {
    let cached = [entry("3", "logs on Build")];
    let hosts = [
        host("local", "This Computer", true, HostState::Loaded { sessions: &[], refreshing: false }),
        host(
            "build",
            "Build",
            false,
            HostState::OfflineWithSessions { error: ProbeError::TimedOut, sessions: &cached },
        ),
    ];
    let query = "logs on Build";
    let rows = build_entries(&hosts, query);
    assert_eq!(summary(&rows), ["[Build: Offline]", query, "---", "RETRY Build: Timed out"]);
    assert_eq!(first_selection(&rows, query), None);
}

#[::core::prelude::v1::test]
fn qualified_create_rejects_ambiguous_unicode_names_in_both_forms() {
    let hosts = [
        host("local", "This Computer", true, HostState::Loaded { sessions: &[], refreshing: false }),
        host("upper", "Étage", false, HostState::Loaded { sessions: &[], refreshing: false }),
        host("lower", "étage", false, HostState::Paused),
    ];
    for query in ["deploy on Étage", "étage: deploy"] {
        let rows = build_entries(&hosts, query);
        assert_eq!(summary(&rows), ["[Multiple hosts match: Étage, étage (2)]"]);
        assert_eq!(first_selection(&rows, query), None);
    }
    assert_eq!(disambiguate_host_names(["Étage", "étage"]), ["Étage", "étage (2)"]);
    assert_eq!(summary(&build_entries(&hosts, "Étage (2): deploy")), ["[étage (2): Paused]"]);
}

#[::core::prelude::v1::test]
fn qualified_create_selects_the_requested_host_once_it_loads() {
    let mut hosts = [
        host("local", "This Computer", true, HostState::Loaded { sessions: &[], refreshing: false }),
        host("build", "Build", false, HostState::Loading),
    ];
    let query = "deploy on Build";
    let mut key = None;
    seed_selection(&build_entries(&hosts, query), query, &mut key);
    assert_eq!(key, None);

    hosts[1].state = HostState::Loaded { sessions: &[], refreshing: false };
    seed_selection(&build_entries(&hosts, query), query, &mut key);
    assert_eq!(key, Some(SelectionKey::Create { host_canonical: "build".into(), query: "deploy".into() }));
}

#[::core::prelude::v1::test]
fn disconnected_current_host_allows_remote_create_only() {
    let hosts = [
        host("local", "This Computer", true, HostState::Disconnected("Disconnected")),
        host("studio", "Studio", false, HostState::Loaded { sessions: &[], refreshing: false }),
    ];
    let r = build_entries(&hosts, "studio: deploy");
    assert_eq!(summary(&r), ["+deploy@Studio", "New@Studio"]);
    assert!(
        matches!(&r[0], Entry::Create { host_canonical, is_current_host: false, .. } if host_canonical == "studio")
    );
}

#[::core::prelude::v1::test]
fn selection_keys_distinguish_create_and_new_session_per_host() {
    let c_local = Entry::Create {
        host_canonical: "local".into(),
        host_address: "local".into(),
        host_name: "This Computer".into(),
        is_current_host: true,
        query: "work".into(),
        multi_host: true,
    };
    let c_studio = Entry::Create {
        host_canonical: "studio".into(),
        host_address: "studio".into(),
        host_name: "Studio".into(),
        is_current_host: false,
        query: "work".into(),
        multi_host: true,
    };
    let n_local = Entry::NewSession {
        host_canonical: "local".into(),
        host_address: "local".into(),
        host_name: "This Computer".into(),
        is_current_host: true,
        query: None,
    };
    let n_studio = Entry::NewSession {
        host_canonical: "studio".into(),
        host_address: "studio".into(),
        host_name: "Studio".into(),
        is_current_host: false,
        query: None,
    };
    assert_ne!(c_local.selection_key(), c_studio.selection_key());
    assert_ne!(n_local.selection_key(), n_studio.selection_key());
    let old_create = c_local.selection_key().unwrap();
    let mut changed_create = c_local;
    if let Entry::Create { query, .. } = &mut changed_create {
        *query = "different name".into();
    }
    assert_eq!(resolve_selection(&[changed_create, c_studio, n_local, n_studio], &old_create), None);
}

#[::core::prelude::v1::test]
fn paused_host_shows_resume_row_and_preserves_order() {
    let local_s = [entry("1", "api")];
    let lab_s = [entry("2", "web")];
    let hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        host("studio", "Studio", false, HostState::Paused),
        host("lab", "Lab", false, HostState::Loaded { sessions: &lab_s, refreshing: false }),
    ];

    let r = build_entries(&hosts, "");
    assert_eq!(
        summary(&r),
        [
            "== This Computer ==",
            "api",
            "== Studio (Paused) ==",
            "RESUME",
            "== Lab ==",
            "web",
            "---",
            "New Session",
            "---",
            "Add Remote Host…",
        ]
    );

    let reordered = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        host("lab", "Lab", false, HostState::Loaded { sessions: &lab_s, refreshing: false }),
        host("studio", "Studio", false, HostState::Paused),
    ];
    assert_eq!(
        summary(&build_entries(&reordered, "")),
        [
            "== This Computer ==",
            "api",
            "== Lab ==",
            "web",
            "== Studio (Paused) ==",
            "RESUME",
            "---",
            "New Session",
            "---",
            "Add Remote Host…",
        ]
    );
}

#[::core::prelude::v1::test]
fn no_match_offers_one_new_session_named_by_the_query() {
    let local_s = [entry("1", "api")];
    let remote_s = [entry("2", "Build")];
    let mut hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        host("studio", "Studio", false, HostState::Loaded { sessions: &remote_s, refreshing: false }),
        host(
            "spare",
            "Spare",
            false,
            HostState::OfflineWithSessions { error: ProbeError::TimedOut, sessions: &local_s },
        ),
    ];
    let entries = build_entries(&hosts, "zzqx");
    assert_eq!(summary(&entries), ["New Session “zzqx”"]);
    assert!(matches!(
        &entries[0],
        Entry::NewSession { host_canonical, is_current_host: true, query: Some(query), .. }
            if host_canonical == "local" && query == "zzqx"
    ));
    assert_eq!(first_selection(&entries, "zzqx"), Some(0));
    assert!(!entries.iter().any(|e| matches!(e, Entry::Create { .. })));
    assert!(!entries.iter().any(|e| matches!(e, Entry::AddRemoteHost)));

    let live = build_entries(&hosts, "Build");
    assert_eq!(summary(&live), ["== Studio ==", "Build", "---", "New Session"]);
    hosts[1].state = HostState::OfflineWithSessions { error: ProbeError::TimedOut, sessions: &remote_s };
    let cached = build_entries(&hosts, "Build");
    assert_eq!(
        summary(&cached),
        ["== Studio (Offline) ==", "Build", "---", "New Session “Build”", "---", "RETRY Studio: Timed out"]
    );
    assert_eq!(first_selection(&cached, "Build"), Some(1));
}

#[::core::prelude::v1::test]
fn paused_host_stays_out_of_search_and_never_hijacks_create() {
    let local_s = [entry("1", "api")];
    let hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        host("studio", "Studio", false, HostState::Paused),
    ];

    assert_eq!(summary(&build_entries(&hosts, "api")), ["== This Computer ==", "api", "---", "New Session"]);
    assert_eq!(summary(&build_entries(&hosts, "work")), ["New Session “work”"]);
    let stud = build_entries(&hosts, "stud");
    assert_eq!(summary(&stud), ["New Session “stud”"]);
    assert_eq!(first_selection(&stud, "stud"), Some(0));
    assert_eq!(summary(&build_entries(&hosts, "work on studio")), ["[Studio: Paused]"]);

    let untrusted = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local_s, refreshing: false })
        },
        host("ssh-box", "SSH Box", false, HostState::Failed(ProbeError::UntrustedHostKey)),
    ];
    assert_eq!(
        summary(&build_entries(&untrusted, "")),
        [
            "== This Computer ==",
            "api",
            "== SSH Box (Offline) ==",
            "RETRY: Host key not trusted",
            "---",
            "New Session",
            "---",
            "Add Remote Host…",
        ]
    );
}

fn issue_hosts<'a>(local: &'a [SessionEntry], remote: &'a [SessionEntry]) -> [HostSnapshot<'a>; 2] {
    [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: local, refreshing: false })
        },
        host("beta", "Lab Beta", false, HostState::Loaded { sessions: remote, refreshing: false }),
    ]
}

#[::core::prelude::v1::test]
fn filter_lists_sessions_whose_names_contain_the_query_ignoring_host_names() {
    let local = [entry("1", "api"), entry("2", "docs"), entry("3", "website"), entry("4", "ci"), entry("5", "release")];
    let remote = [entry("6", "staging")];
    let hosts = issue_hosts(&local, &remote);

    // "This Computer" contains an s and a t, but only session names count.
    assert_eq!(summary(&build_entries(&hosts, "st")), ["== Lab Beta ==", "staging", "---", "New Session"]);
    for query in ["s", "S"] {
        assert_eq!(
            summary(&build_entries(&hosts, query)),
            ["== This Computer ==", "docs", "website", "release", "== Lab Beta ==", "staging", "---", "New Session"]
        );
    }
    assert_eq!(summary(&build_entries(&hosts, "computer")), ["New Session “computer”"]);
    assert_eq!(summary(&build_entries(&hosts, "lab beta")), ["New Session “lab beta”"]);
    // A subsequence that isn't a substring doesn't match.
    assert_eq!(summary(&build_entries(&hosts, "wbs")), ["New Session “wbs”"]);
}

#[::core::prelude::v1::test]
fn matched_characters_are_the_substring_in_the_session_name() {
    let local = [entry("1", "website"), entry("2", "release"), entry("3", "Café Été"), entry("4", "ci")];
    let hosts = issue_hosts(&local, &[]);
    let matches = |query| {
        build_entries(&hosts, query)
            .into_iter()
            .filter_map(|e| match e {
                Entry::Session { label, label_matches, .. } => Some((label, label_matches)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let one = |label: &str, positions: &[usize]| vec![(label.to_owned(), positions.to_vec())];
    assert_eq!(matches("SITE"), one("website", &[3, 4, 5, 6]));
    // The first occurrence, not the tightest or latest one.
    assert_eq!(matches("se"), one("release", &[5, 6]));
    assert_eq!(matches("ÉT"), one("Café Été", &[5, 6]));
    assert_eq!(matches(" ci "), one("ci", &[0, 1]));
    assert_eq!(matches("e"), [("website".to_owned(), vec![1]), ("release".to_owned(), vec![1])]);
    assert!(matches("wbs").is_empty(), "a scattered subsequence doesn't match");
    assert!(matches("websites").is_empty());
}

#[::core::prelude::v1::test]
fn matches_keep_host_and_session_order_and_the_first_is_highlighted() {
    let local = [entry("1", "api"), entry("2", "docs"), entry("3", "website"), entry("4", "ci"), entry("5", "release")];
    let remote = [entry("6", "staging"), entry("7", "s")];
    let hosts = issue_hosts(&local, &remote);

    let r = build_entries(&hosts, "s");
    assert_eq!(
        summary(&r),
        ["== This Computer ==", "docs", "website", "release", "== Lab Beta ==", "staging", "s", "---", "New Session"]
    );
    // An exact name further down doesn't take the highlight from the top row.
    let first = first_selection(&r, "s");
    assert_eq!(first, Some(1));
    assert_eq!(r[1].selection_key(), Some(SelectionKey::Session { host_canonical: "local".into(), id: "2".into() }));
    let mut key = None;
    seed_selection(&r, "s", &mut key);
    assert_eq!(key, r[1].selection_key());

    // Shortcut numbers count the visible sessions from 1, past host headers.
    assert_eq!(session_shortcuts(&r).collect::<Vec<_>>(), [(1, "1"), (2, "2"), (3, "3"), (5, "4"), (6, "5")]);
    let r = build_entries(&hosts, "st");
    assert_eq!(session_shortcuts(&r).collect::<Vec<_>>(), [(1, "1")]);
    assert_eq!(first_selection(&r, "st"), Some(1));
}

#[::core::prelude::v1::test]
fn host_names_that_contain_the_query_add_no_rows_to_a_miss() {
    let local = [entry("1", "api")];
    let cached = [entry("9", "notes")];
    let hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local, refreshing: false })
        },
        host("loaded", "Studio Loaded", false, HostState::Loaded { sessions: &[], refreshing: false }),
        host("paused", "Studio Paused", false, HostState::Paused),
        host("loading", "Studio Loading", false, HostState::Loading),
        host("failed", "Studio Failed", false, HostState::Failed(ProbeError::TimedOut)),
        host(
            "offline",
            "Studio Offline",
            false,
            HostState::OfflineWithSessions { error: ProbeError::TimedOut, sessions: &cached },
        ),
    ];
    for query in ["studio", "Studio Loaded", "paused", "loading", "failed", "offline"] {
        let r = build_entries(&hosts, query);
        assert_eq!(summary(&r), [format!("New Session “{query}”")], "query {query:?}");
        assert_eq!(first_selection(&r, query), Some(0));
    }
    // Every host's row is still in the unfiltered list.
    let all = summary(&build_entries(&hosts, ""));
    for row in ["== Studio Loaded ==", "RESUME", "== Studio Loading (Loading…) ==", "RETRY: Timed out"] {
        assert!(all.iter().any(|r| r == row), "{row:?} missing from {all:?}");
    }
    // A cached session that matches still brings its host's Retry.
    assert_eq!(
        summary(&build_entries(&hosts, "note")),
        [
            "== Studio Offline (Offline) ==",
            "notes",
            "---",
            "New Session “note”",
            "---",
            "RETRY Studio Offline: Timed out"
        ]
    );
}

#[::core::prelude::v1::test]
fn a_literal_session_name_that_looks_qualified_is_listed_on_its_own_host() {
    let local = [entry("1", "api"), entry("2", "Studio: deploy")];
    let studio = [entry("10", "deploy")];
    let mut hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local, refreshing: false })
        },
        host("studio", "Studio", false, HostState::Loaded { sessions: &studio, refreshing: false }),
    ];
    // Studio's own "deploy" doesn't contain the whole query, so only the literal name is listed.
    let r = build_entries(&hosts, "Studio: deploy");
    assert_eq!(
        summary(&r),
        ["== This Computer ==", "Studio: deploy", "---", "[Studio already has “deploy”]", "New@Studio", "New Session"]
    );
    assert_eq!(first_selection(&r, "Studio: deploy"), Some(1));
    assert!(matches!(&r[1], Entry::Session { host_canonical, id, .. } if host_canonical == "local" && id == "2"));

    hosts[1].state = HostState::Loaded { sessions: &[], refreshing: false };
    let r = build_entries(&hosts, "Studio: deploy");
    assert_eq!(
        summary(&r),
        ["== This Computer ==", "Studio: deploy", "---", "+deploy@Studio", "New@Studio", "New Session"]
    );
    assert_eq!(first_selection(&r, "Studio: deploy"), Some(1));
}

#[::core::prelude::v1::test]
fn case_matching_follows_lowercase_forms_that_expand() {
    // The highlighted positions of `query` in a lone session named `label`.
    let highlight = |query: &str, label: &str| {
        let sessions = [entry("1", label)];
        let only = [host("local", "This Computer", true, HostState::Loaded { sessions: &sessions, refreshing: false })];
        build_entries(&only, query).into_iter().find_map(|e| match e {
            Entry::Session { label_matches, .. } => Some(label_matches),
            _ => None,
        })
    };
    // İ lowercases to i and a combining dot, two characters for one.
    let dotted = "\u{e9}\u{130}z";
    assert_eq!(highlight("i\u{307}z", dotted), Some(vec![1, 2]));
    assert_eq!(highlight("\u{130}", dotted), Some(vec![1]));
    assert_eq!(highlight("i", dotted), Some(vec![1]));
    assert_eq!(highlight("Z", dotted), Some(vec![2]), "positions after an expansion stay on their characters");
    assert_eq!(highlight("\u{130}ab", "x\u{130}AB"), Some(vec![1, 2, 3]));
    assert_eq!(highlight("ÉT", "Café Été"), Some(vec![5, 6]));

    // A qualified create of a name that exists in another case offers no duplicate.
    let studio = [entry("10", "café")];
    let local = [entry("1", "api")];
    let hosts = [
        HostSnapshot {
            current_session: Some("1"),
            ..host("local", "This Computer", true, HostState::Loaded { sessions: &local, refreshing: false })
        },
        host("studio", "Studio", false, HostState::Loaded { sessions: &studio, refreshing: false }),
    ];
    assert_eq!(
        summary(&build_entries(&hosts, "CAFÉ on Studio")),
        ["[Studio already has “CAFÉ”]", "New@Studio", "New Session"]
    );
}
