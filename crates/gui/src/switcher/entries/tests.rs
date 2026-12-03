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
fn search_matches_session_and_host_names_with_isolated_retry() {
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

    let r = build_entries(&hosts, "studio api");
    assert_eq!(summary(&r), ["== Studio ==", "api", "---", "New@Studio", "New Session"]);
    assert!(matches!(&r[1], Entry::Session { label_matches, .. } if label_matches == &[0, 1, 2]));
    assert_eq!(match_session("api studio", "api", "Studio").unwrap().1, [0, 1, 2]);

    let r = build_entries(&hosts, "Studio");
    assert_eq!(summary(&r), ["== Studio ==", "api", "frontend", "---", "New@Studio", "New Session"]);
    assert_eq!(summary(&build_entries(&hosts, "Switch to Studio")), ["New Session “Switch to Studio”"]);
    let r = build_entries(&hosts, "stag");
    assert_eq!(summary(&r), ["New Session “stag”", "---", "RETRY Staging: Timed out"]);
    assert_eq!(first_selection(&r, "stag"), Some(0));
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
    assert_eq!(summary(&build_entries(&hosts, "stud")), ["[Studio: Loading sessions…]"]);

    hosts[1].state = HostState::Failed(ProbeError::TimedOut);
    let r = build_entries(&hosts, "stud");
    assert_eq!(summary(&r), ["RETRY Studio: Timed out"]);
    assert_eq!(first_selection(&r, "stud"), Some(0));
    assert_eq!(summary(&build_entries(&hosts, "studio:work")), ["[No matching sessions]"]);

    let remote = [entry("10", "deploy")];
    hosts[1].state = HostState::Loaded { sessions: &remote, refreshing: false };
    let r = build_entries(&hosts, "");
    seed_selection(&r, "", &mut selected);
    let i = resolve_selection(&r, selected.as_ref().unwrap()).unwrap();
    assert!(matches!(&r[i], Entry::Session { id, .. } if id == "10"));

    for (state, status) in
        [(HostState::Loading, "[This Computer: Loading sessions…]"), (HostState::Paused, "RESUME This Computer")]
    {
        hosts[0].state = state;
        assert_eq!(summary(&build_entries(&hosts, "this")), [status]);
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

    for q in ["studio deploy", "studio: deploy", "studio:deploy", "studio/deploy", "deploy on studio"] {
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

    // Longest exact host prefix wins for disambiguated host names like `Studio (2)`.
    let r = build_entries(&hosts, "Studio (2) canary");
    assert!(matches!(
        &r[0],
        Entry::Create { host_canonical, is_current_host: false, query, .. }
            if host_canonical == "studio2" && query == "canary"
    ));

    // A qualified query for an existing session selects it without offering a duplicate Create.
    let r = build_entries(&hosts, "api on studio");
    assert_eq!(first_selection(&r, "api on studio"), Some(1));
    assert!(matches!(
        &r[1],
        Entry::Session { host_canonical, id, .. } if host_canonical == "studio" && id == "10"
    ));
    assert_eq!(summary(&r), ["== Studio ==", "api", "---", "New@Studio", "New Session"]);

    let r = build_entries(&hosts, "This Computer:deploy");
    assert_eq!(summary(&r), ["+deploy@This Computer", "New Session"]);
    assert_eq!(first_selection(&r, "This Computer:deploy"), Some(0));

    let cleared = build_entries(&hosts, "");
    assert_eq!(first_selection(&cleared, ""), Some(1));
    assert!(matches!(cleared.last(), Some(Entry::AddRemoteHost)));
    assert_eq!(session_shortcuts(&cleared).collect::<Vec<_>>(), [(1, "1"), (3, "2"), (4, "3")]);
}

#[::core::prelude::v1::test]
fn disconnected_current_host_allows_remote_create_only() {
    let hosts = [
        host("local", "This Computer", true, HostState::Disconnected("Disconnected")),
        host("studio", "Studio", false, HostState::Loaded { sessions: &[], refreshing: false }),
    ];
    let r = build_entries(&hosts, "studio deploy");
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
fn paused_host_appears_in_search_only_when_name_matches_and_never_hijacks_create() {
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
    assert_eq!(summary(&stud), ["New Session “stud”", "---", "RESUME Studio"]);
    assert_eq!(first_selection(&stud, "stud"), Some(0));
    assert_eq!(summary(&build_entries(&hosts, "work on studio")), ["New Session “work on studio”"]);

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
