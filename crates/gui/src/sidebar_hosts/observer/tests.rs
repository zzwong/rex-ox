use super::*;
use crate::activity::State;

#[test]
fn coalescing_preserves_a_blocked_reentry_even_with_a_covering_sample() {
    let report = |state, sec| json!({"state": state, "updated_at": format!("2026-01-01T00:00:{sec:02}Z")});
    for sampled_through in [0, 2, 4] {
        let mut host = HostSnapshot::default();
        host.activity.load("s", "b", &json!({"records": [report("blocked", 1)]}));
        let mut burst = TerminalEvents::default();
        for (seq, state) in [(2, "working"), (3, "blocked"), (4, "blocked")] {
            burst.note(seq, "program_status_changed", &json!({"record": report(state, seq)}));
        }
        if sampled_through != 0 {
            let state = if sampled_through == 2 { "working" } else { "blocked" };
            host.activity.load("s", "b", &json!({"records": [report(state, sampled_through)]}));
        }
        burst.apply(&mut host, "s", "b", Some(&Sampled { records: sampled_through, ..Sampled::default() }));
        let record = &host.activity.terminals["b"].records[""];
        let expected = crate::activity::parse_rfc3339("2026-01-01T00:00:03Z").unwrap();
        assert_eq!(record.state, State::Blocked);
        assert_eq!(record.transition, Some(expected), "sample through {sampled_through}");
        assert_eq!(record.since, Some(expected), "sample through {sampled_through}");
    }
}

fn block_event(name: &str, payload: Value) -> Value {
    json!({"type": "session_event", "payload": {"session_id": "s", "event": {
        "type": "block_event", "payload": {"block_id": "b", "name": name, "payload": payload}
    }}})
}

fn fixture_publisher() -> Publisher {
    let (tx, _) = watch::channel(None);
    let mut publisher = Publisher::new(Arc::default(), tx);
    publisher.publish(vec![
        HostRead::Sessions(vec![SessionEntry { id: "s".into(), label: "Work".into() }]),
        HostRead::View("s".into(), parse_view("s", fixture_view())),
    ]);
    publisher
}

fn fixture_view() -> Value {
    json!({"view": {
        "session_id": "s", "revision": 4, "active_window_id": "w",
        "windows": [{"window_id": "w", "focused_block_id": "b", "layers": [{"blocks": [{
            "block_id": "b", "label": "Build logs", "flavor": "com.superlogical.terminal.shell"
        }]}]}]
    }})
}

#[test]
fn good_rows_and_activity_survive_failures_but_authoritative_removal_clears_them() {
    let mut host = HostSnapshot::default();
    let list = parse_sessions(&json!({"sessions": [{"session_id": "s", "label": "Work"}]})).unwrap();
    let listed = HostRead::Sessions(list);
    assert!(host.apply(&listed));
    assert!(!host.apply(&listed));
    assert_eq!(host.tabs.get("s"), Some(&SessionTabsState::Loading));

    let wrong_view = parse_view("not-s", fixture_view());
    assert!(wrong_view.is_err());
    assert!(host.apply(&HostRead::View("s".into(), wrong_view)));
    assert!(matches!(host.tabs["s"], SessionTabsState::Unavailable(_)));
    let parsed = parse_view("s", fixture_view()).unwrap();
    assert_eq!(parsed.terminals, HashSet::from(["b".into()]));
    assert!(host.apply(&HostRead::View("s".into(), Ok(parsed))));
    assert_eq!(terminal_title(&host, "s", "b"), Some(true));
    let SessionTabsState::Loaded { revision, active_window_id, tabs } = &host.tabs["s"] else { panic!() };
    assert_eq!(*revision, 4);
    assert_eq!(active_window_id.as_deref(), Some("w"));
    assert_eq!(tabs[0].label, None);
    assert_eq!(tabs[0].labels["b"], "Build logs");
    let block = HostRead::Terminal(TerminalRead {
        session: "s".into(),
        block: "b".into(),
        records: Some((json!({"records": [{"id": "build", "state": "working", "progress": 17}]}), 1)),
        records_requested_at: Instant::now(),
        process: None,
        title: None,
    });
    assert!(host.apply(&block));
    assert!(!host.apply(&block));
    assert_eq!(host.activity.state("b"), Some(State::Working));
    assert!(!host.apply(&HostRead::View("s".into(), Err(ProbeError::TimedOut))));
    let stale = json!({"session_id": "s", "revision": 3, "windows": null});
    assert!(!host.apply(&HostRead::View("s".into(), parse_view("s", stale))));
    host.apply(&HostRead::Status(HostStatus::Offline(ProbeError::TimedOut), None));
    assert_eq!(host.status, HostStatus::Offline(ProbeError::TimedOut));
    assert!(matches!(host.tabs["s"], SessionTabsState::Loaded { .. }));
    assert_eq!(host.sessions[0].label, "Work");
    assert_eq!(host.activity.state("b"), Some(State::Working));

    assert!(parse_sessions(&json!({})).is_err());
    assert!(parse_sessions(&json!({"sessions": [{"session_id": "s"}, {}]})).is_err());
    assert!(host.apply(&HostRead::Sessions(parse_sessions(&json!({"sessions": null})).unwrap())));
    assert!(host.apply(&HostRead::Status(HostStatus::Connected, None)));
    assert!(host.sessions.is_empty() && host.tabs.is_empty() && host.activity.terminals.is_empty());
}

#[test]
fn focused_terminal_title_survives_failure_and_clears_on_empty_or_removal() {
    let mut host = HostSnapshot::default();
    host.apply(&HostRead::Sessions(vec![SessionEntry { id: "s".into(), label: "Work".into() }]));
    host.apply(&HostRead::View("s".into(), parse_view("s", fixture_view())));
    let update = |title: Option<&str>| {
        HostRead::Terminal(TerminalRead {
            session: "s".into(),
            block: "b".into(),
            records: None,
            records_requested_at: Instant::now(),
            process: None,
            title: title.map(|s| (json!({"title": s}), 1)),
        })
    };
    assert!(host.apply(&update(Some("Tests"))));
    assert!(!host.apply(&update(None)));
    assert_eq!(host.activity.title("b"), Some("Tests"));
    assert!(host.apply(&update(Some(""))));
    assert_eq!(host.activity.title("b"), None);
    host.apply(&update(Some("Build")));
    let mut named = fixture_view();
    named["view"]["windows"][0]["label"] = json!("Tools");
    assert!(host.apply(&HostRead::View("s".into(), parse_view("s", named))));
    assert_eq!(terminal_title(&host, "s", "b"), Some(false));
    assert_eq!(terminal_title(&host, "s", "gone"), None);
    let no_windows = json!({"session_id": "s", "revision": 5, "windows": null});
    assert!(host.apply(&HostRead::View("s".into(), parse_view("s", no_windows))));
    assert_eq!(host.activity.title("b"), None);
}

#[tokio::test(flavor = "current_thread")]
async fn second_windows_offline_handoff_cannot_replace_pending_or_applied_inventory() {
    use super::super::{SidebarHost, SidebarHostCache};
    use crate::icons::IconName;

    for removal_is_pending in [true, false] {
        let canonical = format!("/unused-local/sidebar-inventory-{removal_is_pending}.sock");
        let host = SidebarHost {
            address: canonical.clone(),
            canonical: canonical.clone(),
            name: "Build".into(),
            icon: IconName::Server,
            is_local: false,
            is_current: false,
        };
        let entry = |id: &str| SessionEntry { id: id.into(), label: id.into() };
        let mut stale = HostSnapshot {
            // Workspace seeds an outgoing disconnected host as Idle.
            status: HostStatus::Idle,
            sessions: vec![entry("kept"), entry("gone")],
            ..Default::default()
        };
        let mut raw = fixture_view();
        raw["view"]["session_id"] = json!("kept");
        stale.tabs.insert("kept".into(), parse_view("kept", raw).unwrap().tabs);
        stale.activity.sample_title("kept", "b", &json!({"title": "Live title"}), 1, false);

        // Exercise the real bounded channel without yielding to the transport task.
        let mut first = SidebarHostCache::default();
        let shown = HashSet::from([canonical.clone()]);
        first.reconcile(&[host], &[], true, &shown, &tokio::runtime::Handle::current(), |_| true);
        first.note_sessions(&canonical, &[entry("kept")]);
        let input = &first.watchers[&canonical].shared.baselines;
        let (tx, feed) = watch::channel(None);
        let mut publisher = Publisher::new(
            Arc::new(HostSnapshot {
                status: HostStatus::Offline(ProbeError::TimedOut),
                sessions: stale.sessions.clone(),
                has_list: true,
                ..Default::default()
            }),
            tx,
        );
        let mut expected = vec![entry("kept")];
        if !removal_is_pending {
            assert!(publisher.install(input.borrow().clone().unwrap()));
            expected.push(entry("new"));
            publisher.publish(vec![HostRead::Sessions(expected.clone())]);
        }

        let mut second = SidebarHostCache::default();
        second.seed(&canonical, stale);
        let queued = input.borrow().clone().unwrap();
        assert_eq!(queued.at, second.baselines[&canonical].at);
        assert!(publisher.install(queued));
        let latest = feed.borrow().clone().unwrap();
        assert_eq!(latest.snapshot.sessions, expected);
        assert_eq!(latest.snapshot.activity.title("b"), Some("Live title"));
    }
}

#[test]
fn fresh_view_preserves_handoff_metadata_until_each_successful_terminal_read() {
    let list = || HostRead::Sessions(vec![SessionEntry { id: "s".into(), label: "Work".into() }]);
    let view = |revision| {
        let mut raw = fixture_view();
        raw["view"]["revision"] = json!(revision);
        HostRead::View("s".into(), parse_view("s", raw))
    };
    let terminal = |title: Option<Value>, process: Option<Value>| {
        HostRead::Terminal(TerminalRead {
            session: "s".into(),
            block: "b".into(),
            records: None,
            records_requested_at: Instant::now(),
            title: title.map(|v| (v, 1)),
            process: process.map(|v| (v, 1)),
        })
    };
    let mut seed = HostSnapshot::default();
    seed.apply(&list());
    seed.apply(&view(5));
    let foreground = json!({"foreground": {"pid": 20, "name": "node", "script": "/u/bin/pi"}});
    seed.apply(&terminal(Some(json!({"title": "Live title"})), Some(foreground)));
    assert!(seed.activity.program("b").is_some());
    let at = Instant::now();
    let seed = Arc::new(seed);
    let baseline = Baseline { at, snapshot: seed.clone(), inventory_at: Some(at), live: Some((at, seed)) };

    for old_title in [None, Some(json!({"title": "Stale title"}))] {
        let (tx, feed) = watch::channel(None);
        let mut publisher = Publisher::new(Arc::default(), tx);
        publisher.publish(vec![list(), view(4), terminal(old_title, None)]);
        assert!(publisher.install(baseline.clone()));
        assert!(!publisher.install(baseline.clone()));
        publisher.publish(vec![list(), view(6)]);
        let partial = feed.borrow().clone().unwrap();
        assert_eq!(partial.baseline_at, Some(baseline.at));
        assert_eq!(loaded_revision(&partial.snapshot.tabs["s"]), Some(6));
        assert_eq!(partial.snapshot.activity.title("b"), Some("Live title"));
        assert!(partial.snapshot.activity.program("b").is_some());

        let shell = json!({"foreground": {"pid": 10, "name": "zsh"}});
        publisher.publish(vec![terminal(None, Some(shell))]);
        let after_process = feed.borrow().clone().unwrap();
        assert_eq!(after_process.snapshot.activity.title("b"), Some("Live title"));
        assert_eq!(after_process.snapshot.activity.program("b"), None);
        publisher.publish(vec![terminal(Some(json!({"title": ""})), None)]);
        // The bounded channel may carry an already applied live seed with
        // a later list update. It must not restore the cleared metadata.
        let at = baseline.at + Duration::from_secs(1);
        let list_update =
            Baseline { at, snapshot: baseline.snapshot.clone(), inventory_at: Some(at), live: baseline.live.clone() };
        assert!(publisher.install(list_update));
        let cleared = feed.borrow().clone().unwrap();
        assert_eq!(cleared.snapshot.activity.title("b"), None);
        assert_eq!(cleared.snapshot.activity.program("b"), None);
    }
}

#[tokio::test]
async fn ready_details_publish_before_a_delayed_tail_and_survive_transport_loss() {
    for terminals_only in [false, true] {
        for same_epoch in [false, true] {
            let (tx, feed) = watch::channel(None);
            let mut publisher = Publisher::new(Arc::default(), tx);
            let ids = ["fast".to_owned(), "slow".to_owned()];
            let view_for = |id: &str| {
                let mut view = fixture_view();
                view["view"]["session_id"] = json!(id);
                view["view"]["windows"][0]["focused_block_id"] = json!(id);
                view["view"]["windows"][0]["layers"][0]["blocks"][0]["block_id"] = json!(id);
                view
            };
            publisher.publish(vec![HostRead::Sessions(
                ids.iter().map(|id| SessionEntry { id: id.clone(), label: id.clone() }).collect(),
            )]);
            let (views, terminals) = if terminals_only {
                publisher
                    .publish(ids.iter().map(|id| HostRead::View(id.clone(), parse_view(id, view_for(id)))).collect());
                let fields = TerminalFields { title: true, ..Default::default() };
                (Vec::new(), ids.iter().map(|id| ((id.clone(), id.clone()), fields)).collect())
            } else {
                (ids.to_vec(), HashMap::new())
            };
            let tail = Notify::new();
            let rpc = |method, payload: Value| {
                let tail = &tail;
                async move {
                    let id = payload["session_id"].as_str().unwrap();
                    if id == "slow" {
                        tail.notified().await;
                    }
                    match method {
                        "session.view" => Ok((view_for(id), 0)),
                        "block.method" if payload["method"] == "title" => Ok((json!({"title": id}), 0)),
                        _ => panic!("unexpected {method} {payload}"),
                    }
                }
            };
            let link = std::cell::Cell::new(Ok(true));
            let published = |id: &str| {
                let latest = feed.borrow();
                let snapshot = &latest.as_ref().unwrap().snapshot;
                if terminals_only {
                    snapshot.activity.title(id) == Some(id)
                } else {
                    loaded_revision(&snapshot.tabs[id]) == Some(4)
                }
            };
            let connection = || link.get();
            let read = read_details(views, terminals, false, rpc, &connection, &mut publisher);
            tokio::pin!(read);
            assert!(futures::poll!(&mut read).is_pending());
            assert!(published("fast"));
            assert!(!published("slow"));

            link.set(if same_epoch { Ok(false) } else { Err(ProbeError::Unavailable) });
            tail.notify_one();
            assert_eq!(read.await, Err(ProbeError::Unavailable));
            assert!(published("fast"));
            assert_eq!(published("slow"), same_epoch);
        }
    }
}

#[tokio::test]
async fn live_read_timeouts_keep_good_data_and_finish_unrelated_details() {
    for view_timeout in [true, false] {
        let (tx, feed) = watch::channel(None::<Observation>);
        let mut publisher = Publisher::new(Arc::default(), tx);
        let entries = ["s", "last"].map(|id| SessionEntry { id: id.into(), label: id.into() }).to_vec();
        publisher.publish(vec![
            HostRead::Sessions(entries.clone()),
            HostRead::View("s".into(), parse_view("s", fixture_view())),
            HostRead::Status(HostStatus::Connected, None),
        ]);
        Arc::make_mut(&mut publisher.snapshot).activity.sample_title(
            "s",
            "b",
            &json!({"title": "Cached title"}),
            1,
            false,
        );
        let rpc = move |method, payload: Value| async move {
            let sid = payload["session_id"].as_str();
            match method {
                "session.list" => Err(ProbeError::TimedOut),
                "session.view" if sid == Some("s") && view_timeout => Err(ProbeError::TimedOut),
                "session.view" if sid == Some("s") => Ok((fixture_view(), 0)),
                "session.view" => {
                    let mut raw = fixture_view();
                    raw["view"]["session_id"] = json!("last");
                    raw["view"]["windows"][0]["focused_block_id"] = json!("b-last");
                    raw["view"]["windows"][0]["layers"][0]["blocks"][0]["block_id"] = json!("b-last");
                    Ok((raw, 0))
                }
                "block.method" if sid == Some("s") => Err(ProbeError::TimedOut),
                "block.method" => match payload["method"].as_str().unwrap() {
                    "program_status" => Ok((json!({"records": []}), 0)),
                    "process" => Ok((json!({}), 0)),
                    "title" => Ok((json!({"title": "Tail title"}), 0)),
                    other => panic!("unexpected block method {other}"),
                },
                other => panic!("unexpected RPC {other}"),
            }
        };
        read_host(rpc, || Ok(true), &mut Refresh::full(), &mut publisher).await.unwrap();
        let last = feed.borrow().clone().unwrap();
        assert_eq!(last.snapshot.status, HostStatus::Connected);
        assert_eq!(last.snapshot.cached_sessions(), Some(entries.as_slice()));
        assert_eq!(loaded_revision(&last.snapshot.tabs["s"]), Some(4));
        assert_eq!(last.snapshot.activity.title("b"), Some("Cached title"));
        assert_eq!(loaded_revision(&last.snapshot.tabs["last"]), Some(4));
        assert_eq!(last.snapshot.activity.title("b-last"), Some("Tail title"));
    }
}

#[tokio::test]
async fn terminal_reads_retry_timeouts_but_not_invalid_samples() {
    use std::cell::Cell;

    let calls = Cell::new(0);
    let rpc = |_, _: Value| {
        calls.set(calls.get() + 1);
        let calls = &calls;
        async move { if calls.get() == 1 { Err(ProbeError::TimedOut) } else { Ok((json!({"title": "Build"}), 1)) } }
    };
    let link = || Ok(true);
    let fields = TerminalFields { title: true, ..Default::default() };
    let read = read_terminal(rpc, &link, true, "s".into(), "b".into(), fields).await;
    assert_eq!(read.title, Some((json!({"title": "Build"}), 1)));
    assert_eq!(calls.get(), 2);

    // A reply of the wrong shape won't change by asking again.
    let calls = Cell::new(0);
    let rpc = |_, _: Value| {
        calls.set(calls.get() + 1);
        async move { Ok((json!({"title": 42}), 1)) }
    };
    let fields = TerminalFields { title: true, ..Default::default() };
    let read = read_terminal(rpc, &link, true, "s".into(), "b".into(), fields).await;
    assert_eq!(read.title, None);
    assert_eq!(calls.get(), 1);
}

#[test]
fn a_full_read_drops_queued_reads_but_keeps_events() {
    let mut pending = Refresh::default();
    pending.note(1, &block_event("title_changed", Value::Null));
    pending.note(2, &json!({"type": "session_created"}));
    pending
        .note(3, &json!({"type": "session_event", "payload": {"session_id": "s", "event": {"type": "block_closed"}}}));
    assert!(!pending.terminals.is_empty() && pending.inventory && !pending.views.is_empty());
    pending.clear_reads();
    assert!(pending.terminals.is_empty() && !pending.inventory && !pending.all && pending.views.is_empty());
    assert!(pending.activity.contains_key(&("s".into(), "b".into())));
}

#[test]
fn backoff_is_short_then_offline_and_resets_to_first_delay() {
    let mut backoff = SshBackoff::default();
    let err = ProbeError::ConnectionRefused;
    for (secs, status) in [
        (15, HostStatus::Reconnecting(err)),
        (30, HostStatus::Reconnecting(err)),
        (60, HostStatus::Offline(err)),
        (120, HostStatus::Offline(err)),
        (240, HostStatus::Offline(err)),
        (240, HostStatus::Offline(err)),
    ] {
        assert_eq!(backoff.failure(err.into()), (Duration::from_secs(secs), status));
    }
    assert_eq!(backoff.failure(WatchError::NotConnected).1, HostStatus::NotConnected);
    backoff = SshBackoff::default();
    assert_eq!(backoff.failure(err.into()), (FIRST_RETRY, HostStatus::Reconnecting(err)));
}

#[tokio::test]
async fn one_hundred_failing_hosts_share_four_handshake_slots() {
    use std::cell::Cell;

    let queue = Semaphore::new(HANDSHAKES_IN_FLIGHT);
    let peak = Cell::new(0);
    let started = Instant::now();
    let mut hosts = (0..100)
        .map(|id| {
            let mut retry = super::super::retry::Backoff::new(Duration::ZERO);
            if id < 50 {
                retry.left_working(started, started);
            }
            (retry, Vec::new())
        })
        .collect::<Vec<_>>();
    for seconds in 0..=780 {
        let now = started + Duration::from_secs(seconds);
        stream::iter(hosts.iter_mut().filter(|(retry, _)| retry.deadline().is_none_or(|at| at <= now)))
            .for_each_concurrent(None, |(retry, dials)| async {
                let mut setup = InitialSubscription::default();
                setup.reserve(&queue).await;
                peak.set(peak.get().max(HANDSHAKES_IN_FLIGHT - queue.available_permits()));
                dials.push(seconds);
                tokio::task::yield_now().await;
                retry.failure(now, ProbeError::ConnectionRefused);
            })
            .await;
        assert_eq!(queue.available_permits(), HANDSHAKES_IN_FLIGHT);
    }
    assert_eq!(peak.get(), HANDSHAKES_IN_FLIGHT);
    for (_, dials) in &hosts[..50] {
        assert_eq!(dials, &[0, 15, 30, 45, 60, 75, 90, 120, 180, 300, 540, 780]);
    }
    for (_, dials) in &hosts[50..] {
        assert_eq!(dials, &[0, 15, 45, 105, 225, 465, 705]);
    }
}

#[tokio::test]
async fn successful_empty_subscription_clears_an_outage_and_releases_its_slot() {
    let queue = Semaphore::new(1);
    let backoff = Mutex::new(super::super::retry::Backoff::new(Duration::ZERO));
    let start = Tick::now().into_std() - Duration::from_secs(600);
    backoff.lock().unwrap().left_working(start, start);
    backoff.lock().unwrap().failure(Tick::now().into_std(), ProbeError::ConnectionRefused);
    let mut setup = InitialSubscription { recovery: Some(&backoff), ..Default::default() };
    setup.reserve(&queue).await;
    let (tx, rx) = watch::channel(None);
    let status = HostStatus::Offline(ProbeError::ConnectionRefused);
    let mut publisher = Publisher::new(Arc::new(HostSnapshot { status, ..Default::default() }), tx);
    publisher.publish(vec![HostRead::AwaitingFirstList(true)]);
    {
        let current = rx.borrow();
        let snapshot = &current.as_ref().unwrap().snapshot;
        assert_eq!(snapshot.status, status);
        assert!(snapshot.awaiting_first_list);
    }
    publish_subscription("example.test", &mut setup, &mut publisher, vec![], Instant::now());
    let current = rx.borrow();
    let snapshot = &current.as_ref().unwrap().snapshot;
    assert!(!snapshot.awaiting_first_list);
    assert_eq!(snapshot.cached_sessions(), Some(&[][..]));
    assert_eq!(snapshot.status, HostStatus::Connected);
    assert_eq!(queue.available_permits(), 1);
    let connected = setup.connected_at.unwrap();
    let lost = connected + Duration::from_secs(600);
    let mut backoff = backoff.lock().unwrap();
    assert_eq!(backoff.deadline(), None);
    backoff.left_working(connected, lost);
    assert!(matches!(backoff.failure(lost, ProbeError::Unavailable).0, HostStatus::Reconnecting(_)));
}

#[tokio::test]
async fn slot_is_released_before_initial_views_finish() {
    let queue = Semaphore::new(1);
    let mut setup = InitialSubscription::default();
    setup.reserve(&queue).await;
    let (tx, _rx) = watch::channel(None);
    let mut publisher = Publisher::new(Arc::default(), tx);
    let sessions = vec![SessionEntry { id: "s".into(), label: "Work".into() }];
    publish_subscription("example.test", &mut setup, &mut publisher, sessions, Instant::now());
    let mut refresh = Refresh { inventory: false, ..Refresh::full() };
    let read = read_host(
        |method, _| async move {
            assert_eq!(method, "session.view");
            pending().await
        },
        || Ok(true),
        &mut refresh,
        &mut publisher,
    );
    tokio::pin!(read);
    assert!(futures::poll!(&mut read).is_pending());
    assert_eq!(queue.available_permits(), 1);
}

#[tokio::test]
async fn unvisited_ssh_host_is_not_connected() {
    let (tx, mut updates) = watch::channel(None);
    let (_keep_open, baselines) = watch::channel(None);
    let watcher = tokio::spawn(watch_host(
        "ssh://never-visited-observer.example".into(),
        None,
        Arc::new(Notify::new()),
        Arc::default(),
        tx,
        baselines,
        (recovery_hint::generation(), None),
    ));
    let status = time::timeout(Duration::from_secs(1), updates.changed()).await.unwrap();
    assert!(status.is_ok());
    assert_eq!(updates.borrow().as_ref().unwrap().snapshot.status, HostStatus::NotConnected);
    watcher.abort();
}

#[tokio::test]
async fn policy_stop_preserves_the_reason_until_explicit_retry() {
    use crate::{
        icons::IconName,
        sidebar_hosts::{SidebarHost, retry_shared, shared_watcher},
        workspace::tests::accept_test_peer,
    };
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::{
        Message,
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    for ready in [true, false] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let canonical = rex_core::server::canonical_address(&address);
        let host = SidebarHost {
            canonical: canonical.clone(),
            address,
            name: "Lab Alpha".into(),
            icon: IconName::Server,
            is_local: false,
            is_current: false,
        };
        let rt = tokio::runtime::Handle::current();
        let watcher = shared_watcher(&rt, &host, Arc::default());
        let mut updates = watcher.observations.clone();
        let mut peer = accept_test_peer(&listener, false).await;
        let request: Value =
            serde_json::from_str(peer.next().await.unwrap().unwrap().into_text().unwrap().as_str()).unwrap();
        assert_eq!(request["method"], "session.attach_all");
        if ready {
            peer.send(Message::text(
                json!({"type":"response", "id":request["id"], "seq":1,
                "payload":{"sessions":[]}})
                .to_string(),
            ))
            .await
            .unwrap();
            time::timeout(
                Duration::from_secs(2),
                updates.wait_for(|o| o.as_ref().is_some_and(|o| o.snapshot.status == HostStatus::Connected)),
            )
            .await
            .unwrap()
            .unwrap();
        }
        peer.send(Message::Close(Some(CloseFrame {
            code: CloseCode::Policy,
            reason: "the device policy no longer allows this connection".into(),
        })))
        .await
        .unwrap();
        let stopped = HostStatus::Offline(ProbeError::DevicePolicy);
        let update = time::timeout(
            Duration::from_secs(2),
            updates.wait_for(|o| o.as_ref().is_some_and(|o| o.snapshot.status == stopped)),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(update.as_ref().unwrap().snapshot.observer_phase, ObserverPhase::Offline(None));
        drop(update);
        time::pause();
        time::advance(Duration::from_secs(300)).await;
        assert!(time::timeout(Duration::from_secs(1), listener.accept()).await.is_err());
        drop(watcher);
        let replacement = shared_watcher(&rt, &host, Arc::default());
        assert_eq!(replacement.observations.borrow().as_ref().unwrap().snapshot.status, stopped);
        time::advance(Duration::from_secs(300)).await;
        assert!(time::timeout(Duration::from_secs(1), listener.accept()).await.is_err());
        time::resume();
        retry_shared(&canonical);
        let mut next = accept_test_peer(&listener, false).await;
        assert!(time::timeout(Duration::from_secs(2), next.next()).await.unwrap().unwrap().unwrap().is_text());
    }
}

#[tokio::test]
async fn replacement_ssh_forward_wakes_any_backoff_but_unrelated_changes_do_not() {
    let old = Forward { address: "ssh://build".into(), socket: "old.sock".into(), generation: 1 };
    let new = Forward { socket: "replacement.sock".into(), generation: 2, ..old.clone() };
    let (tx, mut changes) = watch::channel(Some(old.clone()));
    let lookup = changes.clone();
    let attempt = wait_for_ssh_attempt(&mut changes, Tick::now() + MAX_RETRY, Some(&old), || lookup.borrow().clone());
    tokio::pin!(attempt);
    assert!(futures::poll!(&mut attempt).is_pending());
    tx.send_replace(None);
    assert!(futures::poll!(&mut attempt).is_pending());
    tx.send_replace(Some(old.clone()));
    assert!(futures::poll!(&mut attempt).is_pending());
    tx.send_replace(Some(new.clone()));
    assert_eq!(time::timeout(Duration::from_secs(1), attempt).await.unwrap(), Some(new));
}

#[tokio::test]
async fn next_attachment_on_the_same_forward_wakes_a_retry_once() {
    let old = Forward { address: "ssh://build".into(), socket: "live.sock".into(), generation: 1 };
    let next = Forward { generation: 2, ..old.clone() };
    let (tx, mut changes) = watch::channel(Some(old.clone()));
    let lookup = changes.clone();
    let wake = Tick::now() + MAX_RETRY;
    {
        let attempt = wait_for_ssh_attempt(&mut changes, wake, Some(&old), || lookup.borrow().clone());
        tokio::pin!(attempt);
        assert!(futures::poll!(&mut attempt).is_pending());
        tx.send_replace(Some(next.clone()));
        assert_eq!(futures::poll!(&mut attempt), std::task::Poll::Ready(Some(next.clone())));
    }
    let attempt = wait_for_ssh_attempt(&mut changes, wake, Some(&next), || lookup.borrow().clone());
    tokio::pin!(attempt);
    assert!(futures::poll!(&mut attempt).is_pending());
}

#[tokio::test]
async fn events_target_only_the_required_fields_and_coalesce_duplicate_notifications() {
    let mut refresh = Refresh::default();
    refresh.note(1, &block_event("desktop_notification", Value::Null));
    assert!(refresh.is_empty());
    refresh.note(2, &block_event("title_changed", Value::Null));
    refresh.note(3, &block_event("title_changed", json!({"title": 42})));
    let calls = std::cell::Cell::new(0);
    let rpc = |method, payload: Value| {
        assert_eq!(method, "block.method");
        assert_eq!(payload["session_id"], "s");
        assert_eq!(payload["block_id"], "b");
        assert_eq!(payload["method"], "title");
        calls.set(calls.get() + 1);
        async { Ok((json!({"title": "OSC title"}), 3)) }
    };
    let mut publisher = fixture_publisher();
    read_host(rpc, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
    assert_eq!(calls.get(), 1);
    assert_eq!(publisher.snapshot.activity.title("b"), Some("OSC title"));

    let mut refresh = Refresh::default();
    refresh.note(4, &json!({"type": "session_moved"}));
    assert!(refresh.inventory && !refresh.all && refresh.views.is_empty());
    refresh.note(5, &json!({"type": "session_event", "payload": {"session_id": "moved", "event": {"type": "session_view_changed"}}}));
    assert_eq!(refresh.views, HashSet::from(["moved".into()]));
}

#[tokio::test]
async fn complete_payloads_use_no_reads_and_coalesce_per_record_id() {
    let mut publisher = fixture_publisher();
    publisher.publish(vec![HostRead::Terminal(TerminalRead {
        session: "s".into(),
        block: "b".into(),
        records: Some((
            json!({"records": [
                {"id": "unmentioned", "state": "done"}, {"id": "drop", "state": "done"}
            ]}),
            0,
        )),
        records_requested_at: Instant::now(),
        process: None,
        title: None,
    })]);
    let mut refresh = Refresh::default();
    refresh.note(1, &block_event("program_status_removed", json!({"ids": ["keep", "drop"]})));
    refresh.note(2, &block_event("process_changed", json!({"foreground": {"pid": 1, "name": "zsh", "cwd": "/work"}})));
    for progress in 0..100 {
        refresh.note(
            3 + 2 * progress,
            &block_event(
                "program_status_changed",
                json!({"id": "keep", "record": {"state": "working", "progress": progress}}),
            ),
        );
        refresh.note(4 + 2 * progress, &block_event("title_changed", json!({"title": format!("Title {progress}")})));
    }
    refresh.note(203, &block_event("process_changed", json!({"foreground": {"pid": 2, "name": "cargo"}})));
    refresh.note(204, &block_event("program_status_changed", json!({"record": {"state": "idle"}})));
    let burst = &refresh.activity[&("s".to_owned(), "b".to_owned())];
    assert_eq!(burst.records.len(), 3);
    assert!(refresh.terminals.is_empty());
    let no_reads = |method, payload| async move { panic!("unexpected {method} {payload}") };
    read_host(no_reads, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
    let t = &publisher.snapshot.activity.terminals["b"];
    assert_eq!(t.records.keys().map(String::as_str).collect::<Vec<_>>(), ["", "keep", "unmentioned"]);
    assert_eq!(t.records["keep"].progress, Some(99));
    assert_eq!(t.front[0].name, "cargo");
    assert_eq!(t.cwd.as_deref(), Some("/work"));
    assert_eq!(publisher.snapshot.activity.title("b"), Some("Title 99"));

    let mut refresh = Refresh::default();
    refresh.note(205, &block_event("title_changed", json!({"title": ""})));
    refresh.note(206, &block_event("process_changed", json!({"foreground": null})));
    read_host(no_reads, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
    assert_eq!(publisher.snapshot.activity.sampled_title("b"), Some(""));
    assert!(publisher.snapshot.activity.terminals["b"].front.is_empty());
}

/// Another host's program ends the same way the window's own does: the
/// server drops the record, and the observer makes the finish from the
/// reason, as the Mac shows it.
#[tokio::test]
async fn a_program_leaving_an_observed_host_marks_the_tab_done() {
    let mut publisher = fixture_publisher();
    let no_reads = |method, payload| async move { panic!("unexpected {method} {payload}") };
    let mut refresh = Refresh::default();
    refresh.note(1, &block_event("program_status_changed", json!({"record": {"state": "working", "app": "cargo"}})));
    read_host(no_reads, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
    assert_eq!(publisher.snapshot.activity.state("b"), Some(State::Working));

    let mut refresh = Refresh::default();
    refresh.note(2, &block_event("program_status_removed", json!({"ids": [""], "reason": "foreground"})));
    read_host(no_reads, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
    assert_eq!(publisher.snapshot.activity.state("b"), Some(State::Done));

    // A repair sample can't list the finish, and doesn't take it away.
    publisher.publish(vec![HostRead::Terminal(TerminalRead {
        session: "s".into(),
        block: "b".into(),
        records: Some((json!({"records": []}), 2)),
        records_requested_at: Instant::now(),
        process: None,
        title: None,
    })]);
    assert_eq!(publisher.snapshot.activity.state("b"), Some(State::Done));

    // A clear is the server tidying up, and takes the mark with it.
    let mut refresh = Refresh::default();
    refresh.note(3, &block_event("program_status_removed", json!({"ids": [""], "reason": "clear"})));
    read_host(no_reads, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
    assert_eq!(publisher.snapshot.activity.state("b"), None);
}

#[tokio::test]
async fn payloads_received_during_samples_overlay_only_older_fields() {
    let mut publisher = fixture_publisher();
    let mut sample = Refresh::default();
    sample.terminals.insert(("s".into(), "b".into()), TerminalFields::ALL);
    let finish = Notify::new();
    let rpc = |method, payload: Value| {
        let finish = &finish;
        async move {
            assert_eq!(method, "block.method");
            match payload["method"].as_str().unwrap() {
                "program_status" => {
                    finish.notified().await;
                    Ok((
                        json!({"records": [{"id": "removed", "state": "working"}, {"id": "unsignalled", "state": "done"}]}),
                        2,
                    ))
                }
                "title" => Ok((json!({"title": "Sample title"}), 3)),
                "process" => Ok((json!({"foreground": {"pid": 1, "name": "zsh"}}), 8)),
                _ => unreachable!(),
            }
        }
    };
    let mut pending = Refresh::default();
    {
        let read = read_host(rpc, || Ok(true), &mut sample, &mut publisher);
        tokio::pin!(read);
        assert!(futures::poll!(&mut read).is_pending());
        pending.note(4, &block_event("program_status_removed", json!({"ids": ["removed"]})));
        pending.note(5, &block_event("program_status_changed", json!({"id": "added", "record": {"state": "working"}})));
        pending.note(6, &block_event("title_changed", json!({"title": "Event title"})));
        pending.note(7, &block_event("process_changed", json!({"foreground": {"pid": 2, "name": "cargo"}})));
        finish.notify_one();
        read.await.unwrap();
    }
    let no_reads = |method, payload| async move { panic!("unexpected {method} {payload}") };
    read_host(no_reads, || Ok(true), &mut pending, &mut publisher).await.unwrap();
    let t = &publisher.snapshot.activity.terminals["b"];
    assert_eq!(t.records.keys().map(String::as_str).collect::<Vec<_>>(), ["added", "unsignalled"]);
    assert_eq!(t.front[0].name, "zsh");
    assert_eq!(publisher.snapshot.activity.title("b"), Some("Event title"));

    // The event must not pin any field against a later repair read.
    let mut sample = Refresh::default();
    sample.terminals.insert(("s".into(), "b".into()), TerminalFields::ALL);
    let rpc = |_, _| async { Ok((json!({"records": [], "foreground": null, "title": "Repaired"}), 9)) };
    read_host(rpc, || Ok(true), &mut sample, &mut publisher).await.unwrap();
    let t = &publisher.snapshot.activity.terminals["b"];
    assert!(t.records.is_empty() && t.front.is_empty());
    assert_eq!(publisher.snapshot.activity.title("b"), Some("Repaired"));
}

#[tokio::test]
async fn cancelling_a_read_does_not_consume_valid_deltas_in_its_batch() {
    let mut publisher = fixture_publisher();
    let mut refresh = Refresh::default();
    refresh.views.insert("s".into());
    refresh.note(1, &block_event("title_changed", json!({"title": "Last on the wire"})));
    let rpc = |method, _| async move {
        assert_eq!(method, "session.view");
        Err(ProbeError::TimedOut)
    };
    {
        let read = read_host(rpc, || Ok(true), &mut refresh, &mut publisher);
        tokio::pin!(read);
        assert!(futures::poll!(&mut read).is_pending());
    }
    publisher.apply_events(refresh.activity);
    assert_eq!(publisher.snapshot.activity.title("b"), Some("Last on the wire"));
}

#[tokio::test]
async fn event_reads_retry_once_after_a_delay_but_not_invalid_samples() {
    use std::cell::RefCell;

    let mut publisher = fixture_publisher();
    let mut refresh = Refresh::default();
    refresh.note(1, &json!({"type": "session_created"}));
    refresh.note(
        2,
        &json!({"type": "session_event", "payload": {"session_id": "s", "event": {"type": "session_view_changed"}}}),
    );
    refresh.note(3, &block_event("title_changed", Value::Null));
    refresh.note(4, &block_event("process_changed", json!({})));
    refresh.note(5, &block_event("program_status_removed", json!({"reason": "clear"})));
    let calls = RefCell::new(HashMap::<String, Vec<Tick>>::new());
    let rpc = |method: &str, payload: Value| {
        let key = payload["method"].as_str().unwrap_or(method);
        let mut calls = calls.borrow_mut();
        let attempts = calls.entry(key.to_owned()).or_default();
        attempts.push(Tick::now());
        let result = match (key, attempts.len()) {
            (_, 1) if key != "title" => Err(ProbeError::TimedOut),
            ("title", 1) => Ok(json!({})),
            ("session.list", 2) => Ok(json!({"sessions": [{"session_id": "s", "label": "New"}]})),
            ("session.view", 2) => Ok(fixture_view()),
            ("title", 2) => Ok(json!({"title": "Recovered"})),
            ("process", 2) => Ok(json!({"foreground": {"pid": 4, "name": "zsh"}})),
            ("program_status", 2) => Err(ProbeError::TimedOut),
            _ => panic!("unexpected {key} attempt {}", attempts.len()),
        };
        async move { result.map(|v| (v, 5)) }
    };
    read_host(rpc, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
    assert_eq!(publisher.snapshot.sessions[0].label, "New");
    // The malformed title reply was not worth asking for again.
    assert_eq!(publisher.snapshot.activity.title("b"), None);
    assert_eq!(publisher.snapshot.activity.terminals["b"].front[0].name, "zsh");
    let calls = calls.into_inner();
    assert_eq!(calls.len(), 5);
    for (method, attempts) in &calls {
        let expected = if method == "title" { 1 } else { 2 };
        assert_eq!(attempts.len(), expected, "{method}");
        if expected == 2 {
            assert!(attempts[1] - attempts[0] >= READ_RETRY, "{method}");
        }
    }
}

#[tokio::test]
async fn retry_requires_live_epoch_and_attach_all_is_not_retried() {
    use std::cell::Cell;

    for link_after in [Ok(false), Err(ProbeError::Unavailable)] {
        let link = Cell::new(Ok(true));
        let calls = Cell::new(0);
        let connection = || link.get();
        let read = read_with_retry(&connection, true, || {
            calls.set(calls.get() + 1);
            async { Err::<(), _>(ProbeError::TimedOut) }
        });
        tokio::pin!(read);
        assert!(futures::poll!(&mut read).is_pending());
        link.set(link_after);
        assert_eq!(read.await, Err(ProbeError::Unavailable));
        assert_eq!(calls.get(), 1);
    }
}

#[tokio::test]
async fn missing_passive_subscription_uses_bootstrap_once() {
    for code in ["method_not_found", "unknown_method", "unsupported_method"] {
        passive_subscription(Some(code)).await;
    }
}

#[tokio::test]
async fn refused_passive_subscription_followed_by_close_only_forbids_bootstrap_for_policy() {
    use crate::workspace::tests::accept_test_peer;
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::{
        Message,
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    for (reason, policy) in
        [("event backlog exceeded", false), ("the device policy no longer allows this connection", true)]
    {
        time::timeout(Duration::from_secs(5), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let next_request =
                |frame: Message| serde_json::from_str::<Value>(frame.into_text().unwrap().as_str()).unwrap();
            let subscription = subscribe(&endpoint);
            tokio::pin!(subscription);
            let (mut first, request) = tokio::select! {
                _ = &mut subscription => panic!("subscription ended before the reply"),
                request = async {
                    let mut peer = accept_test_peer(&listener, false).await;
                    let request = next_request(peer.next().await.unwrap().unwrap());
                    (peer, request)
                } => request,
            };
            assert_eq!(request["method"], "session.attach_all");
            first
                .feed(Message::text(
                    json!({"type":"response", "id":request["id"],
                "error":{"code":"method_not_found"}})
                    .to_string(),
                ))
                .await
                .unwrap();
            first
                .send(Message::Close(Some(CloseFrame { code: CloseCode::Policy, reason: reason.into() })))
                .await
                .unwrap();
            // Do not poll the reply until the observer has processed the close.
            assert!(matches!(first.next().await, None | Some(Err(_)) | Some(Ok(Message::Close(_)))));

            if policy {
                assert!(matches!(subscription.await, Err(ProbeError::DevicePolicy)));
                assert!(time::timeout(Duration::from_millis(150), listener.accept()).await.is_err());
            } else {
                let (observed, ()) = tokio::join!(subscription, async {
                    let mut peer = accept_test_peer(&listener, false).await;
                    let request = next_request(peer.next().await.unwrap().unwrap());
                    assert_eq!(request["method"], "session.bootstrap");
                    peer.send(Message::text(
                        json!({"type":"response", "id":request["id"], "seq":7,
                        "payload":{"attach_all":{"sessions":[]}}})
                        .to_string(),
                    ))
                    .await
                    .unwrap();
                });
                let (_, _, (list, seq), _) = observed.unwrap();
                assert!(parse_sessions(&list).unwrap().is_empty());
                assert_eq!(seq, 7);
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn unanswered_passive_subscription_does_not_use_bootstrap() {
    passive_subscription(None).await;
}

async fn passive_subscription(refusal: Option<&str>) {
    use futures::SinkExt;
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::{
            Message,
            handshake::server::{Request, Response},
        },
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let peer = async {
        let (stream, _) = listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let mut ws = accept_hdr_async(stream, |_: &Request, mut response: Response| {
            response.headers_mut().insert("Sec-WebSocket-Protocol", "rex.control.v1".parse().unwrap());
            Ok(response)
        })
        .await
        .unwrap();
        let read = |frame: Result<Message, _>| {
            serde_json::from_str::<Value>(frame.unwrap().into_text().unwrap().as_str()).unwrap()
        };
        assert_eq!(read(ws.next().await.unwrap())["client"]["kind"], "other");
        ws.send(Message::text(
            r#"{"type":"welcome","protocol":"rex.control.v1","api_revision":24,"limits":{"max_message_bytes":65536}}"#,
        ))
        .await
        .unwrap();
        let initial = read(ws.next().await.unwrap());
        assert_eq!(initial["method"], "session.attach_all");
        let Some(code) = refusal else {
            while let Some(Ok(message)) = ws.next().await {
                assert!(!message.is_text(), "unexpected request: {message}");
            }
            return;
        };
        ws.send(Message::text(json!({"type":"response", "id":initial["id"], "error":{"code":code}}).to_string()))
            .await
            .unwrap();
        assert!(
            matches!(ws.next().await, Some(Ok(Message::Close(_)))),
            "refused subscription must close before bootstrap"
        );
        let (stream, _) = listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let mut ws = accept_hdr_async(stream, |_: &Request, mut response: Response| {
            response.headers_mut().insert("Sec-WebSocket-Protocol", "rex.control.v1".parse().unwrap());
            Ok(response)
        })
        .await
        .unwrap();
        assert_eq!(read(ws.next().await.unwrap())["client"]["kind"], "other");
        ws.send(Message::text(
            r#"{"type":"welcome","protocol":"rex.control.v1","api_revision":24,"limits":{"max_message_bytes":65536}}"#,
        ))
        .await
        .unwrap();
        let fallback = read(ws.next().await.unwrap());
        assert_eq!(fallback["method"], "session.bootstrap");
        assert_eq!(fallback["payload"], json!({"event_scope":"all", "attach_session_ids":[]}));
        ws.send(Message::text(
            json!({"type":"response", "id":fallback["id"], "seq":7,
            "payload":{"attach_all":{"sessions":[{"session_id":"s","label":"Fixture"}]}}})
            .to_string(),
        ))
        .await
        .unwrap();
        assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
    };
    let observe = async {
        let result = subscribe(&endpoint).await;
        if refusal.is_some() {
            let (_ctl, _events, (list, seq), _) = result.unwrap();
            assert_eq!(parse_sessions(&list).unwrap(), [SessionEntry { id: "s".into(), label: "Fixture".into() }]);
            assert_eq!(seq, 7);
        } else {
            assert!(matches!(result, Err(ProbeError::TimedOut)));
        }
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(peer, observe);
    })
    .await
    .unwrap();
}

#[test]
fn dropped_terminal_event_schedules_a_read_without_fabricating_activity() {
    let mut refresh = Refresh::default();
    for name in ["desktop_notification", "program_status_changed"] {
        refresh.note(
            7,
            &json!({"type": "event_dropped", "payload": {
                "event_type": "block_event", "session_id": "s", "block_id": "b",
                "creator_name": "com.superlogical.terminal", "block_event_name": name, "size": 1049000,
            }}),
        );
        assert!(refresh.activity.is_empty());
        assert!(refresh.views.is_empty() && !refresh.inventory);
        assert_eq!(
            refresh.terminals.values().filter(|f| f.records).count(),
            usize::from(name == "program_status_changed")
        );
    }
}

#[tokio::test]
async fn layout_refresh_hydrates_only_new_blocks_and_newly_focused_titles() {
    for (new_focus, new_block, dirty_process, full) in [
        (false, false, false, false),
        (true, false, false, false),
        (true, true, true, false),
        (true, true, false, true),
    ] {
        let mut before = fixture_view();
        let terminal = |id| json!({"block_id": id, "flavor": "com.superlogical.terminal.shell"});
        before["view"]["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(terminal("c"));
        let mut after = before.clone();
        after["view"]["revision"] = json!(5);
        if new_focus {
            after["view"]["windows"][0]["focused_block_id"] = json!("c");
        }
        if new_block {
            after["view"]["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(terminal("d"));
        }
        let (tx, _) = watch::channel(None);
        let mut publisher = Publisher::new(Arc::default(), tx);
        publisher.publish(vec![
            HostRead::Sessions(vec![SessionEntry { id: "s".into(), label: "Work".into() }]),
            HostRead::View("s".into(), parse_view("s", before)),
        ]);
        let calls = std::cell::RefCell::new(HashSet::new());
        let rpc = |method, payload: Value| {
            let value = match method {
                "session.view" => after.clone(),
                "block.method" => {
                    let block = payload["block_id"].as_str().unwrap();
                    let field = payload["method"].as_str().unwrap();
                    assert!(calls.borrow_mut().insert((block.to_owned(), field.to_owned())));
                    json!({"records": [], "title": "Title"})
                }
                _ => panic!("unexpected {method}"),
            };
            async move { Ok((value, 0)) }
        };
        let dirty = if dirty_process {
            HashMap::from([(("s".into(), "c".into()), TerminalFields { process: true, ..Default::default() })])
        } else {
            HashMap::new()
        };
        read_details(vec!["s".into()], dirty, full, rpc, &|| Ok(true), &mut publisher).await.unwrap();
        assert_eq!(loaded_revision(&publisher.snapshot.tabs["s"]), Some(5));
        let mut expected = HashSet::new();
        if new_focus {
            expected.insert(("c", "title"));
        }
        if dirty_process {
            expected.insert(("c", "process"));
        }
        for block in ["b", "c", "d"].into_iter().filter(|block| full || (new_block && *block == "d")) {
            expected.extend([(block, "process"), (block, "program_status")]);
        }
        assert_eq!(calls.into_inner(), expected.into_iter().map(|(b, f)| (b.to_owned(), f.to_owned())).collect());
    }
}

#[test]
fn directed_requests_get_an_error_reply_without_performing_the_action() {
    for kind in ["client_perform_requested", "client_call_requested", "client_prompt_requested"] {
        let event = json!({"type": kind, "payload": {"call_id": "call-1"}});
        let reply = decline_request(&event).unwrap();
        assert_eq!(reply["call_id"], "call-1");
        assert_eq!(reply["error"]["code"], "not_supported");
        assert!(reply.get("result").is_none());
    }
    assert!(decline_request(&json!({"type": "client_prompt_requested"})).is_none());
    assert!(decline_request(&json!({"type": "client_prompt_ended", "payload": {"call_id": "call-2"}})).is_none());
}

#[test]
fn unchanged_attention_does_not_replace_the_snapshot() {
    let (tx, _) = watch::channel(None);
    let mut publisher = Publisher::new(Arc::default(), tx);
    let mut attention = Store::at(None, "example.test");
    publisher.publish(vec![HostRead::Attention(Arc::new(attention.clone()))]);
    let first = publisher.snapshot.clone();
    publisher.publish(vec![HostRead::Attention(Arc::new(attention.clone()))]);
    assert!(Arc::ptr_eq(&first, &publisher.snapshot));
    attention.set_tab("s", "w", crate::attention::TabFlags { unread: true, muted: false });
    publisher.publish(vec![HostRead::Attention(Arc::new(attention))]);
    assert!(publisher.snapshot.attention.as_ref().unwrap().tab("s", "w").unread);
}
