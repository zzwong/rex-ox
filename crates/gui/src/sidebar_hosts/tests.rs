use super::*;
use crate::settings::HostIcon;

fn remote(name: &str, address: &str, paused: bool) -> RemoteHost {
    RemoteHost {
        id: name.into(),
        name: name.into(),
        address: address.into(),
        icon: HostIcon::Server,
        paused,
        home_key: None,
        allow_script_questions: false,
        script_questions_identity: None,
    }
}

#[test]
fn host_order_does_not_follow_current_and_paused_hosts_are_omitted() {
    let local = "/unused-local/sidebar-hosts-order.sock";
    let remotes = [
        remote("Build", "ssh://build.example", false),
        remote("Studio", "wss://Studio.Example:443/", false),
        remote("Duplicate", "studio.example", false),
        remote("Paused", "paused.example", true),
        remote("Still Paused", "https://paused.example", false),
    ];
    let hosts = ordered_hosts(local, "https://studio.example", &remotes);
    assert_eq!(hosts.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["This Computer", "Build", "Studio"]);
    assert!(hosts[0].is_local);
    assert!(hosts[2].is_current);
    assert_eq!(ordered_hosts(local, "paused.example", &remotes).len(), 3);
    let extra = ordered_hosts(local, "https://extra.example", &remotes);
    assert_eq!(&extra[..2], &hosts[..2]);
    assert_eq!(extra[3].name, "Current Server");
    assert!(extra[3].is_current);
}

#[test]
fn numbered_host_qualification_follows_configured_order_when_the_current_host_changes() {
    use crate::{
        switcher::{Entry, first_selection},
        workspace::tests::{install_test_terminal_peer, open_test_workspace_at, with_test_workspace_at},
    };

    const FIRST: &str = "https://first.example.invalid";
    const SECOND: &str = "https://second.example.invalid";
    with_test_workspace_at(
        module_path!(),
        "numbered_host_qualification_follows_configured_order_when_the_current_host_changes",
        FIRST,
        |first, cx| {
            let rt = first.read(cx).unwrap().rt.clone();
            let second = open_test_workspace_at(&rt, SECOND, cx);
            for workspace in [first, second] {
                workspace
                    .update(cx, |ws, _, _| {
                        let (_rt, _peer) = install_test_terminal_peer(ws);
                        ws.local_server = "/fixture/local.sock".into();
                        ws.settings.remote_hosts = vec![
                            RemoteHost { id: "x".into(), ..remote("Other", "https://other.example.invalid", false) },
                            RemoteHost { id: "y".into(), ..remote("Étage", FIRST, false) },
                            RemoteHost { id: "x".into(), ..remote("étage", SECOND, false) },
                        ];
                        for address in [FIRST, SECOND] {
                            ws.host_sessions.set_loaded(&server::canonical_address(address), vec![], Instant::now());
                        }
                        for query in ["deploy on étage (2)", "Étage (2): deploy"] {
                            let rows = ws.picker_entries(query);
                            let selected = first_selection(&rows, query).unwrap();
                            let Entry::Create { host_address, .. } = &rows[selected] else { panic!("expected Create") };
                            assert_eq!(host_address, SECOND, "current host: {}", ws.endpoint());
                        }
                        let sidebar = ordered_hosts(&ws.local_server, ws.endpoint(), &ws.settings.remote_hosts);
                        let headers: Vec<_> = ws
                            .picker_entries("")
                            .into_iter()
                            .filter_map(|row| match row {
                                Entry::HostHeader { host_address, host_name, .. } => Some((host_address, host_name)),
                                _ => None,
                            })
                            .collect();
                        let listed = ws.listed_hosts();
                        assert_eq!(listed[0].address, ws.endpoint());
                        for (i, host) in sidebar.iter().enumerate() {
                            let label = listed.iter().find(|h| h.canonical == host.canonical).unwrap();
                            assert_eq!(label.name, host.name);
                            assert_eq!(headers[i].0, host.address);
                            assert_eq!(headers[i].1, host.name);
                        }
                    })
                    .unwrap();
            }
        },
    );
}

#[test]
fn a_hidden_paused_host_keeps_its_number_in_the_sidebar() {
    let local = "/fixture/local.sock";
    let remotes = [remote("Build", "first.example.invalid", true), remote("Build", "second.example.invalid", false)];
    let sidebar = ordered_hosts(local, local, &remotes);
    assert_eq!(sidebar.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["This Computer", "Build (2)"]);
}

#[test]
fn local_alias_is_ignored_and_no_active_remotes_keeps_only_the_current_host() {
    let local = "/unused-local/sidebar-hosts-fallback.sock";
    let alias = format!("unix://{local}");
    let remotes = [remote("Renamed", &alias, true), remote("Paused", "paused.example", true)];
    let local_hosts = ordered_hosts(local, &alias, &remotes);
    assert_eq!(local_hosts.len(), 1);
    assert_eq!(local_hosts[0].name, "This Computer");
    assert!(local_hosts[0].is_current && local_hosts[0].is_local);
    let cli = ordered_hosts(local, "cli.example", &remotes);
    assert_eq!(cli.len(), 1);
    assert!(cli[0].is_current && !cli[0].is_local);
    let paused_cli = ordered_hosts(local, "https://paused.example", &remotes);
    assert_eq!(paused_cli.len(), 1);
    assert!(paused_cli[0].is_current && !paused_cli[0].is_local);
    assert_eq!(paused_cli[0].name, "Paused");
}

#[tokio::test(flavor = "current_thread")]
async fn relay_bounds_queued_updates_and_replays_retained_rows_to_late_subscribers() {
    let state = |label: &str| {
        Some(Observation {
            baseline_at: None,
            snapshot: Arc::new(HostSnapshot {
                status: HostStatus::Offline(ProbeError::TimedOut),
                sessions: vec![SessionEntry { id: "s".into(), label: label.into() }],
                has_list: true,
                ..Default::default()
            }),
        })
    };
    let (tx, observations) = watch::channel(state("original"));
    let (emit, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut first = Box::pin(relay(observations, "example.test".into(), 1, move |update| emit.send(update).is_ok()));
    assert!(futures::poll!(&mut first).is_pending());
    let first_update = rx.try_recv().unwrap();
    assert_eq!(first_update.observation.snapshot.sessions[0].label, "original");
    tx.send_replace(state("superseded"));
    tx.send_replace(state("latest"));
    assert!(futures::poll!(&mut first).is_pending());
    assert!(rx.try_recv().is_err());

    let (emit, mut late_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut late = Box::pin(relay(tx.subscribe(), "example.test".into(), 2, move |update| emit.send(update).is_ok()));
    assert!(futures::poll!(&mut late).is_pending());
    let late_update = late_rx.try_recv().unwrap();
    assert_eq!(late_update.observation.snapshot.sessions[0].label, "latest");
    assert_eq!(late_update.observation.snapshot.status, HostStatus::Offline(ProbeError::TimedOut));
    drop(first_update);
    assert!(futures::poll!(&mut first).is_pending());
    assert_eq!(rx.try_recv().unwrap().observation.snapshot.sessions[0].label, "latest");
}

#[tokio::test(flavor = "current_thread")]
async fn borrowed_picker_snapshot_reports_failure_even_with_a_cached_list() {
    let error = ProbeError::TimedOut;
    let snapshot = HostSnapshot { status: HostStatus::Offline(error), ..Default::default() };
    let (tx, mut feed) = watch::channel(Some(Observation { snapshot: Arc::new(snapshot.clone()), baseline_at: None }));
    assert_eq!(wait_for_sessions(&mut feed, Duration::ZERO).await, Err(error));
    for sessions in [vec![SessionEntry { id: "s".into(), label: "Work".into() }], Vec::new()] {
        let mut snapshot = snapshot.clone();
        snapshot.replace_sessions(&sessions);
        for status in [HostStatus::Offline(error), HostStatus::Reconnecting(error)] {
            snapshot.status = status;
            tx.send_replace(Some(Observation { snapshot: Arc::new(snapshot.clone()), baseline_at: None }));
            assert_eq!(wait_for_sessions(&mut feed, Duration::ZERO).await, Err(error));
        }
        for status in [HostStatus::Loading, HostStatus::Connected] {
            snapshot.status = status;
            tx.send_replace(Some(Observation { snapshot: Arc::new(snapshot.clone()), baseline_at: None }));
            assert_eq!(wait_for_sessions(&mut feed, Duration::ZERO).await, Ok(sessions.clone()));
        }
    }
    drop(tx);
    assert_eq!(wait_for_sessions(&mut feed, Duration::ZERO).await, Ok(Vec::new()));
}

#[tokio::test(flavor = "current_thread")]
async fn handoff_seed_survives_old_replay_until_the_shared_watcher_acknowledges_it() {
    let remotes = [remote("Build", "build-handoff.example", false)];
    let local = "/unused-local/sidebar-hosts-handoff.sock";
    let hosts = ordered_hosts(local, local, &remotes);
    let host = &hosts[1].canonical;
    let rt = Handle::current();
    let mut first = SidebarHostCache::default();
    let mut second = SidebarHostCache::default();
    let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
    first.reconcile(&hosts, &[], true, &all, &rt, |_| true);

    let apply = |cache: &mut SidebarHostCache, observation| {
        cache.apply(SidebarHostUpdate {
            canonical: host.clone(),
            generation: cache.watchers[host].generation,
            observation,
            _ack: oneshot::channel().0,
        })
    };
    let entry = |id: &str, label: &str| SessionEntry { id: id.into(), label: label.into() };
    let view = |revision| SessionTabsState::Loaded { revision, active_window_id: None, tabs: Vec::new() };
    let revision = |cache: &SidebarHostCache| loaded_revision(&cache.get(host).unwrap().tabs["s"]);
    let observed = |name, rev, baseline_at, status, delay| Observation {
        snapshot: Arc::new(HostSnapshot {
            status,
            observer_phase: ObserverPhase::from_status(status, delay),
            sessions: vec![entry("s", name)],
            tabs: HashMap::from([("s".into(), view(rev))]),
            has_list: true,
            ..Default::default()
        }),
        baseline_at,
    };
    assert!(apply(&mut first, observed("Observer", 3, None, HostStatus::Connected, None)));

    second.seed(
        host,
        HostSnapshot {
            status: HostStatus::Connected,
            sessions: vec![entry("s", "Live"), entry("extra", "New live session")],
            tabs: HashMap::from([("s".into(), view(7))]),
            ..Default::default()
        },
    );
    second.reconcile(&hosts, &[], true, &all, &rt, |_| true);
    assert!(Arc::ptr_eq(&first.watchers[host].shared, &second.watchers[host].shared));
    assert_eq!(second.observer(host).unwrap().1, ObserverPhase::NotConnected(None));
    let baseline_at = second.baselines[host].at;
    let offline = HostStatus::Offline(ProbeError::TimedOut);
    let delay = Some(RetryDelay::Seconds60);
    let failure = observed("Observer", 3, None, offline, delay);
    assert!(apply(&mut first, failure.clone()));
    assert!(apply(&mut second, failure));
    assert_eq!(first.observer(host).unwrap().1, ObserverPhase::Offline(delay));
    assert_eq!(second.observer(host).unwrap().1, ObserverPhase::Offline(delay));
    let snapshot = second.get(host).unwrap();
    assert_eq!(snapshot.status, offline);
    assert_eq!(snapshot.sessions, [entry("s", "Live"), entry("extra", "New live session")]);
    assert_eq!(revision(&second), Some(7));

    assert!(!apply(&mut second, observed("Old in-flight read", 4, None, offline, delay)));
    assert_eq!(second.get(host).unwrap().sessions[0].label, "Live");

    let newest = observed("Fresh inventory", 8, Some(baseline_at), HostStatus::Connected, None);
    assert!(apply(&mut second, newest.clone()));
    assert_eq!(revision(&second), Some(8));
    assert!(!second.baselines.contains_key(host));
    assert!(apply(&mut first, newest));
    assert_eq!(revision(&first), Some(8));
}

#[tokio::test(flavor = "current_thread")]
async fn definitive_session_list_removes_rows_even_if_the_next_observation_is_offline() {
    let local = "/unused-local/sidebar-hosts-session-gone.sock";
    let hosts = ordered_hosts(local, local, &[remote("Build", "build-gone.example", false)]);
    let host = &hosts[1].canonical;
    let entry = |id: &str| SessionEntry { id: id.into(), label: id.into() };
    let mut before = HostSnapshot {
        status: HostStatus::Connected,
        sessions: vec![entry("kept"), entry("gone")],
        ..Default::default()
    };
    before.tabs.insert("gone".into(), SessionTabsState::Loading);
    before.activity.sample_title("gone", "b", &serde_json::json!({"title": "Old title"}), 1, false);
    let mut cache = SidebarHostCache::default();
    cache.seed(host, before.clone());
    let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
    cache.reconcile(&hosts, &[], true, &all, &Handle::current(), |_| true);
    let generation = cache.watchers[host].generation;
    let old_baseline = cache.baselines[host].clone();
    cache.note_sessions(host, &[entry("kept")]);
    let shared = &cache.watchers[host].shared;
    shared.note_baseline(&old_baseline);
    let pending = shared.baselines.borrow().clone().unwrap();
    assert_eq!(pending.snapshot.sessions, [entry("kept")]);
    assert_eq!(pending.live.as_ref().map(|(at, _)| *at), Some(old_baseline.at));
    let pruned = cache.get(host).unwrap();
    assert_eq!(pruned.sessions, [entry("kept")]);
    assert!(!pruned.tabs.contains_key("gone"));
    assert_eq!(pruned.activity.title("b"), None);

    before.status = HostStatus::Offline(ProbeError::TimedOut);
    before.has_list = true;
    assert!(cache.apply(SidebarHostUpdate {
        canonical: host.clone(),
        generation,
        observation: Observation { snapshot: Arc::new(before), baseline_at: Some(old_baseline.at) },
        _ack: oneshot::channel().0,
    }));
    let after = cache.get(host).unwrap();
    assert_eq!(after.status, HostStatus::Offline(ProbeError::TimedOut));
    assert_eq!(after.sessions, [entry("kept")]);
}

#[tokio::test(flavor = "current_thread")]
async fn an_older_observation_cannot_bring_back_a_confirmed_missing_tab() {
    let local = "/unused-local/sidebar-tabs-gone.sock";
    let remotes = [remote("Build", "ssh://tabs-gone.example", false)];
    let hosts = ordered_hosts(local, local, &remotes);
    let host = &hosts[1].canonical;
    let snapshot = |revision| {
        let (_, active_window_id, tabs) = crate::sidebar::parse_view_tabs(&serde_json::json!({
            "active_window_id": "gone", "windows": [{"window_id": "gone"}, {"window_id": "kept"}]
        }));
        HostSnapshot {
            sessions: vec![SessionEntry { id: "s".into(), label: "Work".into() }],
            tabs: HashMap::from([("s".into(), SessionTabsState::Loaded { revision, active_window_id, tabs })]),
            has_list: true,
            ..Default::default()
        }
    };
    let mut cache = SidebarHostCache::default();
    cache.seed(host, snapshot(2));
    cache.note_missing_tab(host, "s", "gone", 3);
    assert!(!cache.is_watching(host));
    let check = |cache: &SidebarHostCache, absent| {
        let tabs = cache.get(host).unwrap().loaded_tabs("s").unwrap();
        assert_eq!(tabs.iter().all(|tab| tab.id != "gone"), absent);
        assert!(tabs.iter().any(|tab| tab.id == "kept"));
    };
    check(&cache, true);
    let all = hosts.iter().map(|h| h.canonical.clone()).collect();
    cache.reconcile(&hosts, &remotes, true, &all, &Handle::current(), |_| true);
    let generation = cache.watchers[host].generation;
    let baseline_at = cache.baselines[host].at;
    for (revision, absent) in [(2, true), (3, true), (4, false)] {
        assert!(cache.apply(SidebarHostUpdate {
            canonical: host.clone(),
            generation,
            observation: Observation { snapshot: Arc::new(snapshot(revision)), baseline_at: Some(baseline_at) },
            _ack: oneshot::channel().0,
        }));
        check(&cache, absent);
    }
    cache.note_missing_tab(host, "s", "gone", 3);
    check(&cache, false);
}

#[tokio::test(flavor = "current_thread")]
async fn pausing_preserves_last_rows_but_removing_forgets_them() {
    let addr = "ssh://paused.example";
    let rt = Handle::current();
    let mut cache = SidebarHostCache::default();
    cache.note_sessions(addr, &[SessionEntry { id: "s".into(), label: "Editor".into() }]);
    for paused in [true, false] {
        let remotes = [remote("Editor host", addr, paused)];
        let hosts = ordered_hosts("/unused-local", "/unused-local", &remotes);
        let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
        cache.reconcile(&hosts, &remotes, true, &all, &rt, |_| true);
        assert_eq!(cache.is_watching(addr), !paused);
        assert_eq!(cache.get(addr).unwrap().sessions[0].label, "Editor");
        if !paused {
            assert_eq!(cache.get(addr).unwrap().status, HostStatus::NotConnected);
        }
    }
    cache.reconcile(&[], &[], false, &HashSet::new(), &rt, |_| true);
    assert!(cache.get(addr).is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn visible_windows_share_a_watcher_and_cancellation_invalidates_queued_reads() {
    let local = "/unused-local/sidebar-hosts-watch.sock";
    let remotes = [remote("SSH", "ssh://dev.example", false)];
    let hosts = ordered_hosts(local, "https://current.example", &remotes);
    let host = &hosts[0].canonical;
    let rt = Handle::current();
    let no_messages = |_| true;
    let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
    let mut first = SidebarHostCache::default();
    let mut second = SidebarHostCache::default();
    // No watcher can run until this current-thread test yields.
    first.reconcile(&hosts, &remotes, true, &all, &rt, no_messages);
    second.reconcile(&hosts, &remotes, true, &all, &rt, no_messages);
    assert_eq!(first.get(&hosts[1].canonical).unwrap().status, HostStatus::NotConnected);
    assert!(first.is_watching(host));
    assert!(first.is_watching(&hosts[1].canonical));
    assert!(!first.is_watching(&hosts[2].canonical));
    assert!(!Arc::ptr_eq(&first.watchers[host].shared, &first.watchers[&hosts[1].canonical].shared));
    assert!(Arc::ptr_eq(&first.watchers[host].shared, &second.watchers[host].shared));
    let generation = first.watchers[host].generation;
    let update = || SidebarHostUpdate {
        canonical: host.clone(),
        generation,
        observation: Observation {
            baseline_at: None,
            snapshot: Arc::new(HostSnapshot { status: HostStatus::Connected, has_list: true, ..Default::default() }),
        },
        _ack: oneshot::channel().0,
    };
    assert!(first.apply(update()));
    first.reconcile(&hosts, &remotes, false, &all, &rt, no_messages);
    assert!(!first.is_watching(host));
    assert!(second.is_watching(host));
    assert!(!first.apply(update()));
    assert_eq!(first.get(host).unwrap().status, HostStatus::Connected);
    first.retry(host);
    first.reconcile(&hosts, &remotes, true, &all, &rt, no_messages);
    assert!(!first.apply(update()));
    assert!(Arc::ptr_eq(&first.watchers[host].shared, &second.watchers[host].shared));
    let cached = first.take(host).unwrap();
    assert_eq!(cached.status, HostStatus::Loading);
    assert_eq!(cached.cached_sessions(), Some(&[][..]));
    assert!(first.get(host).is_none());
    second.cancel();
}

#[tokio::test]
async fn handoff_baselines_and_last_subscriber_restart_preserve_the_outage_deadline() {
    let address = "unix:///unused-local/sidebar-hosts-outage.sock";
    let local = "/unused-local/sidebar-hosts-outage-local.sock";
    let remotes = [remote("Work", address, false)];
    let hosts = ordered_hosts(local, local, &remotes);
    let canonical = &hosts[1].canonical;
    let all = hosts.iter().map(|host| host.canonical.clone()).collect();
    let rt = Handle::current();
    let now = Instant::now();
    let lost = now - Duration::from_secs(600);
    note_connection_left(address, lost - Duration::from_secs(60), lost);
    let retry = direct_retry(address, canonical).unwrap();
    retry.backoff.lock().unwrap().failure(now, ProbeError::ConnectionRefused);
    let deadline = retry.backoff.lock().unwrap().deadline();
    let mut first = SidebarHostCache::default();
    let mut second = SidebarHostCache::default();
    first.seed(canonical, HostSnapshot { has_list: true, ..Default::default() });
    let reconcile = |cache: &mut SidebarHostCache| cache.reconcile(&hosts, &remotes, true, &all, &rt, |_| true);
    reconcile(&mut first);
    reconcile(&mut second);
    assert!(Arc::ptr_eq(&first.watchers[canonical].shared, &second.watchers[canonical].shared));
    let original = Arc::downgrade(&first.watchers[canonical].shared);
    let wait_for_baseline = |cache: &SidebarHostCache| cache.watchers[canonical].shared.observations.clone();
    wait_for_baseline(&second)
        .wait_for(|update| update.as_ref().is_some_and(|o| o.baseline_at.is_some()))
        .await
        .unwrap();
    second.note_sessions(canonical, &[]);
    note_connection_left(address, lost, now);
    assert_eq!(retry.backoff.lock().unwrap().deadline(), deadline);
    second.cancel();
    assert!(original.upgrade().is_some());
    first.cancel();
    assert!(original.upgrade().is_none());

    reconcile(&mut second);
    let mut updates = wait_for_baseline(&second);
    updates.wait_for(|update| update.as_ref().is_some_and(|o| o.baseline_at.is_some())).await.unwrap();
    assert_eq!(retry.backoff.lock().unwrap().deadline(), deadline);
    assert_eq!(updates.borrow().as_ref().unwrap().snapshot.status, HostStatus::Offline(ProbeError::ConnectionRefused));
    retry_shared(canonical);
    tokio::time::timeout(
        Duration::from_secs(5),
        updates.wait_for(|update| {
            update.as_ref().is_some_and(|o| matches!(o.snapshot.status, HostStatus::Offline(_)))
                && retry.backoff.lock().unwrap().deadline() > deadline
        }),
    )
    .await
    .unwrap()
    .unwrap();
    let new_deadline = retry.backoff.lock().unwrap().deadline().unwrap();
    assert!(new_deadline >= now + Duration::from_secs(60));
    assert!(new_deadline > deadline.unwrap());
}

#[tokio::test]
async fn a_new_active_loss_wakes_an_observer_waiting_on_an_old_outage() {
    let address = "unix:///unused-local/sidebar-hosts-new-outage.sock";
    let canonical = server::canonical_address(address);
    let now = Instant::now();
    let old_loss = now - Duration::from_secs(600);
    let old_connection = old_loss - Duration::from_secs(1);
    note_connection_left(address, old_connection, old_loss);
    let retry = direct_retry(address, &canonical).unwrap();
    assert_eq!(
        retry.backoff.lock().unwrap().failure(now, ProbeError::ConnectionRefused).0,
        HostStatus::Offline(ProbeError::ConnectionRefused)
    );

    let wait = retry.wait_until_due();
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    note_connection_left(address, old_connection, now);
    assert!(futures::poll!(&mut wait).is_pending());
    note_connection_left(address, now - Duration::from_secs(15), now);
    assert!(futures::poll!(&mut wait).is_ready());
    assert_eq!(
        retry.backoff.lock().unwrap().failure(now, ProbeError::ConnectionRefused).0,
        HostStatus::Reconnecting(ProbeError::ConnectionRefused)
    );
}

#[tokio::test]
async fn retry_queued_by_a_hidden_sidebar_does_not_bypass_a_later_policy_stop() {
    use crate::workspace::tests::accept_test_peer;
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        Message,
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let canonical = server::canonical_address(&address);
    let local = "/fixture/local.sock";
    let remotes = [remote("Lab Alpha", &address, false)];
    let hosts = ordered_hosts(local, local, &remotes);
    let shown = HashSet::from([canonical.clone()]);
    let rt = Handle::current();
    let reconcile = |cache: &mut SidebarHostCache, visible| {
        cache.reconcile(&hosts, &remotes, visible, &shown, &rt, |_| true);
    };
    let (mut first, mut second) = (SidebarHostCache::default(), SidebarHostCache::default());
    first.note_sessions(&canonical, &[]);
    reconcile(&mut first, false);
    reconcile(&mut second, true);
    let mut updates = second.watchers[&canonical].shared.observations.clone();
    let mut peer = accept_test_peer(&listener, false).await;
    let request: serde_json::Value =
        serde_json::from_str(&peer.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(request["method"], "session.attach_all");
    peer.send(Message::text(
        serde_json::json!({"type":"response", "id":request["id"], "seq":1,
        "payload":{"sessions":[]}})
        .to_string(),
    ))
    .await
    .unwrap();
    let wait_for = |mut updates: watch::Receiver<Option<Observation>>, status| async move {
        tokio::time::timeout(
            Duration::from_secs(2),
            updates.wait_for(|o| o.as_ref().is_some_and(|o| o.snapshot.status == status)),
        )
        .await
        .unwrap()
        .unwrap();
    };
    wait_for(updates.clone(), HostStatus::Connected).await;
    first.retry(&canonical);
    assert!(!first.is_watching(&canonical));
    peer.send(Message::Close(Some(CloseFrame {
        code: CloseCode::Policy,
        reason: "the device policy no longer allows this connection".into(),
    })))
    .await
    .unwrap();
    let offline = HostStatus::Offline(ProbeError::DevicePolicy);
    wait_for(updates.clone(), offline).await;

    reconcile(&mut first, true);
    assert!(Arc::ptr_eq(&first.watchers[&canonical].shared, &second.watchers[&canonical].shared));
    assert!(tokio::time::timeout(Duration::from_millis(150), listener.accept()).await.is_err());
    assert_eq!(updates.borrow_and_update().as_ref().unwrap().snapshot.status, offline);

    first.retry(&canonical);
    let mut next = accept_test_peer(&listener, false).await;
    assert!(tokio::time::timeout(Duration::from_secs(2), next.next()).await.unwrap().unwrap().unwrap().is_text());
}

#[tokio::test]
async fn retrying_a_connected_host_keeps_its_watcher() {
    let local = "/unused-local/sidebar-hosts-retry.sock";
    let remotes = [remote("SSH", "ssh://retry.example", false)];
    let hosts = ordered_hosts(local, "https://current.example", &remotes);
    let host = &hosts[0].canonical;
    let rt = Handle::current();
    let mut cache = SidebarHostCache::default();
    let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
    cache.reconcile(&hosts, &remotes, true, &all, &rt, |_| true);
    let generation = cache.watchers[host].generation;
    assert!(cache.apply(SidebarHostUpdate {
        canonical: host.clone(),
        generation,
        observation: Observation {
            baseline_at: None,
            snapshot: Arc::new(HostSnapshot { status: HostStatus::Connected, has_list: true, ..Default::default() }),
        },
        _ack: oneshot::channel().0,
    }));
    cache.retry(host);
    assert_eq!(cache.watchers[host].generation, generation);
    assert_eq!(cache.get(host).unwrap().status, HostStatus::Connected);
    cache.cancel();
}

#[tokio::test]
async fn filtering_a_host_out_stops_its_observer_and_showing_it_starts_it_again() {
    let local = "/unused-local/sidebar-hosts-filter.sock";
    let remotes = [remote("Build", "filter.example", false)];
    let hosts = ordered_hosts(local, local, &remotes);
    let remote = &hosts[1].canonical;
    let rt = Handle::current();
    let mut cache = SidebarHostCache::default();
    let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
    cache.reconcile(&hosts, &remotes, true, &all, &rt, |_| true);
    assert!(cache.is_watching(remote));

    let only_local: HashSet<String> = HashSet::from([hosts[0].canonical.clone()]);
    cache.reconcile(&hosts, &remotes, true, &only_local, &rt, |_| true);
    assert!(!cache.is_watching(remote));
    assert!(cache.get(remote).is_some(), "the last rows stay for when it is listed again");

    cache.reconcile(&hosts, &remotes, true, &all, &rt, |_| true);
    assert!(cache.is_watching(remote));
    cache.cancel();
}
