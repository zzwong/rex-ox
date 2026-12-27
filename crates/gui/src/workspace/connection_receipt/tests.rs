use super::*;

#[::core::prelude::v1::test]
fn input_rows_coalesce_and_respect_capture_and_connection() {
    let start = boot_time();
    let make_rows = || {
        let mut recorder = Recorder::new(start, Baseline::Connected);
        recorder.input_connection = Some(42);
        Rows::new(recorder)
    };
    let binding = InputBinding::default();
    assert_eq!(binding.capture(42), None);
    let old = make_rows();
    binding.bind(1, &old);
    let token = binding.capture(42).unwrap();
    drop(old);
    assert_eq!(binding.capture(42), None);
    let rows = make_rows();
    binding.bind(2, &rows);
    binding.failure(42, token, InputFailure::Unclassified);
    let token = binding.capture(42).unwrap();
    assert_eq!(binding.capture(43), None);
    for _ in 0..256 {
        binding.failure(42, token, InputFailure::Refused);
        binding.failure(42, token, InputFailure::WaitingDiscarded);
    }
    binding.recovered(42, token);
    binding.failure(42, token, InputFailure::Refused);
    {
        let mut guard = rows.inner.lock().unwrap();
        // A busy receipt cannot delay a reply or emit an observation on the wrong connection.
        binding.failure(42, token, InputFailure::Unclassified);
        let recorder = guard.as_mut().unwrap();
        recorder.observe(start, Transition::Back(Handshake::Resumed));
        recorder.input_connection = Some(43);
    }
    binding.failure(42, token, InputFailure::ReplyLost);
    binding.failure(43, token, InputFailure::Deadline);
    let guard = rows.inner.lock().unwrap();
    let text = guard.as_ref().unwrap().render();
    assert_eq!(
        text.lines().skip(2).map(|line| line.split_once(' ').unwrap().1).collect::<Vec<_>>(),
        [
            "connected C1",
            "input refused C1",
            "waiting input discarded C1",
            "input refused C1",
            "back C2 handshake resumed",
            "input outcome unknown (deadline) C2",
        ]
    );
}

#[::core::prelude::v1::test]
fn receipt_v1_allowlist_and_client_observation_order() {
    let start = Duration::from_secs(100);
    let mut recorder = Recorder::new(start, Baseline::Connected);
    for (ms, transition) in [
        (99, Transition::Lost),
        (100, Transition::Lost), // A second loss before an accepted Back has no new segment.
        (299, Transition::Back(Handshake::Resumed)),
        (300, Transition::Lost),
        (310, Transition::Back(Handshake::Fresh)),
        (320, Transition::Gone),
    ] {
        recorder.observe(start + Duration::from_millis(ms), transition);
    }
    assert_eq!(
        recorder.render(),
        concat!(
            "receipt v1\nW1 H1\n0 connected C1\n0 control lost C1\n",
            "2 back C2 handshake resumed\n3 control lost C2\n3 back C3 handshake fresh\n3 gone C3\n",
        ),
    );
}

#[::core::prelude::v1::test]
fn offline_baseline_does_not_backfill_prior_incidents() {
    let mut recorder = Recorder::new(Duration::ZERO, Baseline::Disconnected);
    assert_eq!(recorder.render(), "receipt v1\nW1 H1\n0 disconnected\n");
    recorder.observe(Duration::from_secs(1), Transition::Disconnected);
    recorder.observe(Duration::from_secs(2), Transition::Back(Handshake::Fresh));
    assert_eq!(recorder.render(), "receipt v1\nW1 H1\n0 disconnected\n10 disconnected\n20 back C1 handshake fresh\n",);
    let mut recorder = Recorder::new(Duration::ZERO, Baseline::Reconnecting { loss_observed: true });
    recorder.observe(Duration::from_secs(1), Transition::Gone);
    assert_eq!(recorder.render(), "receipt v1\nW1 H1\n0 disconnected\n10 gone C1\n");
    assert_eq!(Recorder::new(Duration::ZERO, Baseline::Connecting).render(), "receipt v1\nW1 H1\n0 connecting\n",);
}

#[::core::prelude::v1::test]
fn stream_aliases_follow_the_installation_and_capture_across_control_recovery() {
    // Two installations of the same pane can overlap while the retired worker winds down.
    let old = StreamBinding::default();
    let old_peer = old.observer();
    old_peer(StreamPhase::SnapshotOpened);
    let rows = Rows::new(Recorder::new(boot_time(), Baseline::Connected));
    old.bind(&rows);
    old_peer(StreamPhase::TransportSilent);
    rows.inner.lock().unwrap().as_mut().unwrap().observe(boot_time(), Transition::Back(Handshake::Resumed));
    old_peer(StreamPhase::Resumed);
    let replacement = StreamBinding::default();
    replacement.bind(&rows);
    let live_peer = replacement.observer();
    drop(old);
    old_peer(StreamPhase::Ended);
    live_peer(StreamPhase::SnapshotOpened);
    let phases = |rows: &Rows| {
        rows.inner
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .render()
            .lines()
            .skip(2)
            .map(|line| line.split_once(' ').unwrap().1.to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        phases(&rows),
        [
            "connected C1",
            "S1 data transport silent",
            "back C2 handshake resumed",
            "S1 resumed",
            "S2 snapshot stream opened"
        ]
    );

    let in_flight = rows.inner.clone();
    drop(rows);
    assert!(in_flight.lock().unwrap().is_none());
    live_peer(StreamPhase::ResumeRefused);
    let fresh = Rows::new(Recorder::new(boot_time(), Baseline::Connected));
    replacement.bind(&fresh);
    old_peer(StreamPhase::Ended);
    live_peer(StreamPhase::WaitingForControl);
    assert_eq!(phases(&fresh), ["connected C1", "S1 waiting for control"]);
}

#[::core::prelude::v1::test]
fn remote_route_is_live_state_not_an_attempt_or_a_replayed_incident() {
    let binding = StreamBinding::for_pane(true);
    let peer = binding.observer();
    let capture = || {
        let rows = Rows::new(Recorder::new(boot_time(), Baseline::Connected));
        binding.bind(&rows);
        rows.inner.lock().unwrap().as_ref().unwrap().render()
    };
    assert!(!capture().contains("route:"));
    peer(StreamPhase::GuestOpened);
    let active = capture();
    assert!(active.ends_with("S1 route: pane host (guest)\n"));
    assert!(!active.contains("opened"));
    peer(StreamPhase::LinkDropped);
    peer(StreamPhase::GuestFallback);
    assert!(!capture().contains("route:"));
    peer(StreamPhase::SnapshotOpened);
    assert!(capture().ends_with("S1 route: workspace server\n"));
    peer(StreamPhase::Ended);
    assert!(!capture().contains("route:"));
}

#[::core::prelude::v1::test]
fn ring_evicts_whole_rows_and_caps_decimal_widths() {
    let mut recorder = Recorder::new(Duration::ZERO, Baseline::Connected);
    recorder.segment = u32::MAX - (LIMIT as u32 + 1);
    let now = LIFETIME - Duration::from_millis(1);
    for _ in 1..LIMIT {
        recorder.observe(now, Transition::Back(Handshake::Resumed));
    }
    assert_eq!(recorder.len, LIMIT);
    assert_eq!(recorder.omitted, 0);
    assert!(recorder.render().lines().nth(2).unwrap().ends_with("connected C1"));
    for _ in 0..2 {
        recorder.observe(now, Transition::Back(Handshake::Resumed));
    }
    assert_eq!(recorder.omitted, 2);
    assert_eq!(recorder.len, LIMIT);
    assert_eq!(recorder.render().lines().nth(3).unwrap(), "5999 back C4294967168 handshake resumed");
    assert_eq!(recorder.render().lines().last().unwrap(), "5999 back C4294967295 handshake resumed");

    recorder.omitted = u32::MAX;
    let max = recorder.render();
    assert_eq!(max.lines().nth(2), Some("earlier rows omitted: 4294967295"));
    assert_eq!(max.lines().count(), LIMIT + 3);
    assert!(max.is_ascii() && max.len() <= 16 * 1024);
    recorder.observe(now, Transition::Back(Handshake::Fresh));
    recorder.observe(now, Transition::Lost);
    assert_eq!(recorder.render(), max);

    let mut recorder = Recorder::new(Duration::ZERO, Baseline::Connected);
    recorder.len = LIMIT;
    recorder.omitted = u32::MAX;
    recorder.observe(now, Transition::Lost);
    assert_eq!(recorder.omitted, u32::MAX);
}
