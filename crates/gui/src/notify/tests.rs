use std::{
    fs,
    sync::atomic::{AtomicBool, AtomicUsize},
};

use super::{ActivityFocus::*, *};

fn terminal_workspace<'a>(window: u64, server: &'a str, shown_session: &'a str) -> TerminalWorkspace<'a> {
    TerminalWorkspace {
        window: WindowId::from(window),
        server,
        shown_session: Some(shown_session),
        control_current: true,
    }
}

#[test]
fn terminal_desktop_owner_picks_one_window_for_the_same_session() {
    let live = [
        terminal_workspace(2, "unix:///lab/rex.sock", "session-a"),
        terminal_workspace(1, "/lab/rex.sock", "session-a"),
    ];
    assert_eq!(terminal_desktop_owner("/lab/rex.sock", "session-a", live), Some(WindowId::from(1)));
}

#[test]
fn terminal_desktop_owner_prefers_windows_showing_the_session_on_its_host() {
    let live = [
        terminal_workspace(1, "host-b", "session-a"),
        terminal_workspace(2, "host-a", "session-b"),
        terminal_workspace(3, "host-a", "session-a"),
    ];
    assert_eq!(terminal_desktop_owner("host-a", "session-a", live), Some(WindowId::from(3)));
    assert_eq!(terminal_desktop_owner("host-a", "session-b", live), Some(WindowId::from(2)));
    assert_eq!(terminal_desktop_owner("host-b", "session-a", live), Some(WindowId::from(1)));
}

#[test]
fn terminal_desktop_owner_falls_back_to_the_lowest_window_on_the_reporting_host() {
    let live = [
        terminal_workspace(1, "host-b", "unshown-on-a"),
        terminal_workspace(3, "host-a", "session-b"),
        terminal_workspace(2, "host-a", "session-a"),
    ];
    assert_eq!(terminal_desktop_owner("host-a", "unshown-on-a", live), Some(WindowId::from(2)));
    assert_eq!(terminal_desktop_owner("host-c", "session-a", live), None);
}

#[test]
fn terminal_desktop_owner_skips_a_workspace_without_current_control() {
    let paused = TerminalWorkspace { control_current: false, ..terminal_workspace(1, "host-a", "session-a") };
    let other = [paused, terminal_workspace(2, "host-a", "session-a")];
    assert_eq!(terminal_desktop_owner("host-a", "session-a", other), Some(WindowId::from(2)));
    let fallback = [paused, terminal_workspace(2, "host-a", "session-b")];
    assert_eq!(terminal_desktop_owner("host-a", "session-a", fallback), Some(WindowId::from(2)));
    assert_eq!(terminal_desktop_owner("host-a", "session-a", [paused]), None);
}

#[test]
fn terminal_desktop_owner_passes_to_the_survivor_when_the_owner_closes() {
    let first = terminal_workspace(1, "host-a", "session-a");
    let second = terminal_workspace(2, "host-a", "session-a");
    assert_eq!(terminal_desktop_owner("host-a", "session-a", [first, second]), Some(WindowId::from(1)));
    assert_eq!(terminal_desktop_owner("host-a", "session-a", [second]), Some(WindowId::from(2)));
}

#[test]
fn activity_delivery_claims_are_scoped_to_the_reporting_record() {
    let key = ActivityDelivery {
        host: "host-a".into(),
        session: "session-a".into(),
        block: "block-a".into(),
        id: String::new(),
        state: State::Done,
        at: UNIX_EPOCH,
        inferred: false,
    };
    let mut reports = RecentReports::default();
    for report in [
        key.clone(),
        ActivityDelivery { host: "host-b".into(), ..key.clone() },
        ActivityDelivery { session: "session-b".into(), ..key.clone() },
        ActivityDelivery { block: "block-b".into(), ..key.clone() },
        ActivityDelivery { id: "build".into(), ..key.clone() },
        ActivityDelivery { state: State::Error, ..key.clone() },
        ActivityDelivery { at: UNIX_EPOCH + Duration::from_nanos(1), ..key.clone() },
        ActivityDelivery { inferred: true, ..key.clone() },
    ] {
        assert!(reports.claim(report.clone(), WindowId::from(1)));
        assert!(!reports.claim(report, WindowId::from(2)));
    }
    assert!(!reports.claim(key, WindowId::from(2)));
}

#[test]
fn activity_delivery_allows_a_repeat_from_the_claiming_window() {
    let key = ActivityDelivery {
        host: "host".into(),
        session: "session".into(),
        block: "block".into(),
        id: String::new(),
        state: State::Done,
        at: UNIX_EPOCH,
        inferred: false,
    };
    let mut reports = RecentReports::default();
    assert!(reports.claim(key.clone(), WindowId::from(1)));
    assert!(!reports.claim(key.clone(), WindowId::from(2)));
    assert!(reports.claim(key.clone(), WindowId::from(1)));
    assert!(!reports.claim(key, WindowId::from(2)));
}

fn delivery(at_nanos: u64) -> ActivityDelivery {
    ActivityDelivery {
        host: "host-a".into(),
        session: "session-a".into(),
        block: "block-a".into(),
        id: String::new(),
        state: State::Done,
        at: UNIX_EPOCH + Duration::from_nanos(at_nanos),
        inferred: false,
    }
}

fn peer_reports(dir: &Path, pid: u32, channel: Channel) -> RecentReports {
    RecentReports::sharing(channel, SharedClaims::in_runtime_dir(dir, "unix:path=/lab/bus", pid).unwrap())
}

#[test]
fn one_report_is_claimed_by_one_process() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let mut first = peer_reports(dir.path(), 1, Channel::Desktop);
    let mut second = peer_reports(dir.path(), 2, Channel::Desktop);
    assert!(first.claim(delivery(1), WindowId::from(1)));
    assert!(!second.claim(delivery(1), WindowId::from(1)));
    // The loser stays out for the same report, even from its own window.
    assert!(!second.claim(delivery(1), WindowId::from(1)));
    // A later event with the same text is another report.
    assert!(second.claim(delivery(2), WindowId::from(1)));
    assert!(!first.claim(delivery(2), WindowId::from(1)));
}

#[test]
fn the_sound_and_the_notification_are_claimed_separately() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let mut quiet_process_sound = peer_reports(dir.path(), 1, Channel::Sound);
    let mut other_process_desktop = peer_reports(dir.path(), 2, Channel::Desktop);
    assert!(quiet_process_sound.claim(delivery(1), WindowId::from(1)));
    assert!(other_process_desktop.claim(delivery(1), WindowId::from(1)));
}

#[test]
fn windows_in_one_process_play_a_report_once() {
    let mut sounds = RecentReports::default();
    assert!(sounds.claim(delivery(1), WindowId::from(1)));
    assert!(!sounds.claim(delivery(1), WindowId::from(2)));
    assert!(sounds.claim(delivery(2), WindowId::from(2)));
}

#[test]
fn activity_delivery_history_is_bounded() {
    let mut reports = RecentReports::default();
    let key = ActivityDelivery {
        host: "host".into(),
        session: "session".into(),
        block: "block".into(),
        id: String::new(),
        state: State::Done,
        at: UNIX_EPOCH,
        inferred: false,
    };
    for nanos in 0..=MAX_RECENT_REPORTS as u64 {
        assert!(reports.claim(
            ActivityDelivery { at: UNIX_EPOCH + Duration::from_nanos(nanos), ..key.clone() },
            WindowId::from(1),
        ));
    }
    assert_eq!(reports.order.len(), MAX_RECENT_REPORTS);
    assert_eq!(reports.claimed.len(), MAX_RECENT_REPORTS);
    let latest = ActivityDelivery { at: UNIX_EPOCH + Duration::from_nanos(MAX_RECENT_REPORTS as u64), ..key.clone() };
    assert!(!reports.claim(latest, WindowId::from(2)));
    assert!(reports.claim(key, WindowId::from(2)));
}

#[test]
fn activity_sends_desktop_notifications_only_outside_rex() {
    let s = Settings::default();
    let decide = |focus, in_view| decide_activity(&s, State::Done, focus, in_view);
    assert_eq!(decide(ReceivingWindow, true), AlertDecision::suppressed());
    for (focus, in_view, in_app_toast, desktop) in [
        (ReceivingWindow, false, true, false),
        (OtherRexWindow, true, false, false),
        (OtherRexWindow, false, false, false),
        (OutsideRex, true, false, true),
        (OutsideRex, false, false, true),
    ] {
        assert_eq!(
            decide(focus, in_view),
            AlertDecision { in_app_toast, desktop, sound: Some(SoundChoice::Success), urgency: Urgency::Normal }
        );
    }
}

#[test]
fn desktop_activity_notifications_are_independent_of_tab_indicators() {
    let mut s = Settings::default();
    for (global, status, desktop) in [(true, true, true), (false, true, false), (true, false, false)] {
        s.show_system_notifications = global;
        s.blocked_rule.notifications = status;
        for (global_tabs, status_tabs) in [(true, true), (true, false), (false, true), (false, false)] {
            s.show_activity_in_tabs = global_tabs;
            s.blocked_rule.tabs = status_tabs;
            assert_eq!(tab_shows_state(&s, State::Blocked), global_tabs && status_tabs);
            let decision = decide_activity(&s, State::Blocked, OutsideRex, false);
            assert_eq!(decision.desktop, desktop);
            assert_eq!(for_tab(decision, true), AlertDecision::suppressed());
            assert_eq!(decide_activity(&s, State::Blocked, ReceivingWindow, true), AlertDecision::suppressed());
            assert_eq!(decide_activity(&s, State::Blocked, ReceivingWindow, false).in_app_toast, status);
        }
    }
}

#[test]
fn activity_gating_respects_sound_settings_and_urgency() {
    let mut s = Settings::default();
    assert_eq!(
        decide_activity(&s, State::Working, OutsideRex, false),
        AlertDecision { in_app_toast: false, desktop: false, sound: None, urgency: Urgency::Low }
    );

    s.working_rule.notifications = true;
    s.working_rule.play_sound = true;
    s.working_rule.sound = SoundChoice::Subtle;
    assert_eq!(
        decide_activity(&s, State::Working, OutsideRex, false),
        AlertDecision { in_app_toast: false, desktop: true, sound: Some(SoundChoice::Subtle), urgency: Urgency::Low }
    );

    s.play_sounds = false;
    assert_eq!(decide_activity(&s, State::Done, OutsideRex, false).sound, None);
    s.play_sounds = true;
    s.sound_volume = 0;
    assert_eq!(decide_activity(&s, State::Done, OutsideRex, false).sound, None);
}

#[test]
fn every_status_master_masks_all_channels_without_changing_child_choices() {
    for (state, edit) in [
        (State::Working, (|s: &mut Settings| &mut s.working_rule) as fn(&mut Settings) -> &mut ActivityRule),
        (State::Blocked, |s: &mut Settings| &mut s.blocked_rule),
        (State::Error, |s: &mut Settings| &mut s.error_rule),
        (State::Done, |s: &mut Settings| &mut s.done_rule),
    ] {
        let mut s = Settings::default();
        let rule = edit(&mut s);
        rule.tabs = true;
        rule.notifications = true;
        rule.play_sound = true;
        let sound = rule.sound;
        assert!(tab_shows_state(&s, state));
        assert!(decide_activity(&s, state, ReceivingWindow, false).in_app_toast);
        assert!(decide_activity(&s, state, OutsideRex, false).desktop);
        assert_eq!(decide_activity(&s, state, ReceivingWindow, false).sound, Some(sound));
        assert_eq!(decide_activity(&s, state, ReceivingWindow, true), AlertDecision::suppressed());
        assert_eq!(for_tab(decide_activity(&s, state, OutsideRex, false), true), AlertDecision::suppressed());

        edit(&mut s).enabled = false;
        assert!(!activity_state_enabled(&s, state));
        assert!(!tab_shows_state(&s, state));
        assert_eq!(decide_activity(&s, state, ReceivingWindow, false), AlertDecision::suppressed());
        assert_eq!(decide_activity(&s, state, OutsideRex, false), AlertDecision::suppressed());

        edit(&mut s).enabled = true;
        assert_eq!(decide_activity(&s, state, ReceivingWindow, false).sound, Some(sound));
        assert!(decide_activity(&s, state, OutsideRex, false).desktop);
        assert!(tab_shows_state(&s, state));

        let rule = edit(&mut s);
        rule.tabs = false;
        rule.notifications = false;
        assert!(activity_state_enabled(&s, state));
        assert!(!tab_shows_state(&s, state));
        assert!(!decide_activity(&s, state, ReceivingWindow, false).in_app_toast);
        assert!(!decide_activity(&s, state, OutsideRex, false).desktop);
        assert_eq!(decide_activity(&s, state, OutsideRex, false).sound, Some(sound));
    }
    let s = Settings::default();
    assert!(activity_state_enabled(&s, State::Idle));
    assert!(!tab_shows_state(&s, State::Idle));
    assert_eq!(decide_activity(&s, State::Idle, OutsideRex, false), AlertDecision::suppressed());
}

/// Play sound is its own switch per status, over the master Play sounds
/// and the volume.
#[test]
fn play_sound_gates_the_sound_alone() {
    let mut s = Settings::default();
    s.done_rule.play_sound = false;
    let decided = decide_activity(&s, State::Done, OutsideRex, false);
    assert_eq!(decided.sound, None);
    assert!(decided.desktop, "the notification still goes out");

    s.done_rule.play_sound = true;
    assert_eq!(decide_activity(&s, State::Done, OutsideRex, false).sound, Some(SoundChoice::Success));
}

#[test]
fn terminal_notifications_respect_focus_and_toggle() {
    let mut s = Settings::default();
    assert_eq!(decide_terminal(&s, ReceivingWindow, true), AlertDecision::suppressed());
    for (focus, in_view, in_app_toast, desktop) in [
        (ReceivingWindow, false, true, false),
        (OtherRexWindow, true, true, false),
        (OtherRexWindow, false, true, false),
        (OutsideRex, true, false, true),
        (OutsideRex, false, false, true),
    ] {
        let decision = decide_terminal(&s, focus, in_view);
        assert_eq!(decision, AlertDecision { in_app_toast, desktop, sound: None, urgency: Urgency::Normal });
        assert_eq!(for_tab(decision, true), AlertDecision::suppressed());
    }
    s.terminal_notifications = false;
    for focus in [ReceivingWindow, OtherRexWindow, OutsideRex] {
        for in_view in [true, false] {
            assert_eq!(decide_terminal(&s, focus, in_view), AlertDecision::suppressed());
        }
    }
}

#[test]
fn tab_shows_state_checks_master_and_per_rule_flags() {
    let mut s = Settings::default();
    assert!(tab_shows_state(&s, State::Working));
    assert!(tab_shows_state(&s, State::Blocked));
    assert!(tab_shows_state(&s, State::Done));
    assert!(tab_shows_state(&s, State::Error));
    assert!(!tab_shows_state(&s, State::Idle));

    s.working_rule.tabs = false;
    assert!(!tab_shows_state(&s, State::Working));
    assert!(tab_shows_state(&s, State::Done));

    s.show_activity_in_tabs = false;
    assert!(!tab_shows_state(&s, State::Done));
    assert!(!tab_shows_state(&s, State::Blocked));
}

#[test]
fn format_notification_handles_osc9_osc777_and_place() {
    assert_eq!(format_notification("", "", "Tab 1"), None);
    assert_eq!(format_notification("", "hello", ""), Some(("hello".into(), "".into())));
    assert_eq!(format_notification("", "hello", "Tab 2"), Some(("hello".into(), "Tab 2".into())));
    assert_eq!(format_notification("Build", "", "Tab 1"), Some(("Build".into(), "Tab 1".into())));
    assert_eq!(
        format_notification("Build", "All tests pass", "main"),
        Some(("Build".into(), "All tests pass · main".into()))
    );
}

struct FakeNotifications {
    markup: bool,
    fail_lookup: usize,
    lookups: AtomicUsize,
    delivered: mpsc::UnboundedSender<(String, String, Vec<String>)>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl FakeNotifications {
    fn get_capabilities(&self) -> zbus::fdo::Result<Vec<&str>> {
        if self.lookups.fetch_add(1, Ordering::Relaxed) + 1 == self.fail_lookup {
            return Err(zbus::fdo::Error::Failed("capabilities unavailable".into()));
        }
        Ok(if self.markup { vec!["body", "actions", "body-markup"] } else { vec!["body", "actions"] })
    }

    #[allow(clippy::too_many_arguments)] // The notification service has a fixed wire signature.
    fn notify(
        &self,
        app_name: &str,
        _replaces_id: u32,
        _icon: &str,
        summary: &str,
        body: String,
        actions: Vec<String>,
        hints: HashMap<&str, Variant<'_>>,
        _expiry: i32,
    ) -> u32 {
        assert_eq!(app_name, "Rex Ox");
        assert_eq!(hints["desktop-entry"].downcast_ref::<&str>().unwrap(), "io.github.zzwong.RexOx");
        self.delivered.send((summary.to_owned(), body, actions)).unwrap();
        1
    }
}

#[tokio::test]
async fn desktop_body_uses_the_current_daemons_markup_capability() {
    check_desktop_bodies(&[(true, 0, &[Some(true)]), (false, 1, &[None, Some(false)])]).await;
}

#[tokio::test]
async fn desktop_body_recovers_markup_support_after_a_failed_lookup() {
    check_desktop_bodies(&[(true, 1, &[None, Some(true)])]).await;
}

#[tokio::test]
async fn desktop_body_and_focus_survive_a_transient_capability_failure() {
    check_desktop_bodies(&[(true, 2, &[Some(true), Some(true)])]).await;
}

// Each delivery expects unknown capabilities (None) or known capabilities with or without markup.
// Unknown capabilities count as markup, so those bodies arrive escaped too.
async fn check_desktop_bodies(services: &[(bool, usize, &[Option<bool>])]) {
    use tokio::io::{AsyncBufReadExt, BufReader};

    // The test's scratch directory can be longer than a Unix socket path.
    static NEXT_BUS: AtomicU64 = AtomicU64::new(0);
    let suffix = NEXT_BUS.fetch_add(1, Ordering::Relaxed);
    let mut daemon = tokio::process::Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
        .arg(format!("--address=unix:abstract=rex-ox-notify-{}-{suffix}", std::process::id()))
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("dbus-daemon is required for the notification wire test");
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).await.unwrap();
        assert!(!address.trim().is_empty(), "private notification bus exited without printing an address");
        let bus = || zbus::connection::Builder::address(address.trim());
        let client = bus().build().await.unwrap();
        let (deliver, requests) = mpsc::unbounded_channel();
        let (activated, _activations) = mpsc::unbounded_channel();
        let connected = AtomicBool::new(false);
        let notifier = tokio::spawn(run_notifier(requests, activated, async move || {
            assert!(!connected.swap(true, Ordering::Relaxed), "the notifier must keep its session");
            setup_dbus(&client).await
        }));
        let (delivered, mut received) = mpsc::unbounded_channel();
        let (summary, body) =
            format_notification("Build <b>now</b> & later", "A <b>note</b> & B &lt;", "<i>main</i>").unwrap();
        let literal = "A <b>note</b> & B &lt; · <i>main</i>";
        assert_eq!(body, literal);
        let target = NotificationTarget {
            source: WindowId::from(1),
            host: "/lab/server.sock".into(),
            session: "session".into(),
            block: Some("pane".into()),
        };
        let request = NotificationRequest { summary, body, urgency: Urgency::Normal, target: Some(target) };

        for &(markup, fail_lookup, expected) in services {
            let service = bus()
                .serve_at(
                    DBUS_PATH,
                    FakeNotifications {
                        markup,
                        fail_lookup,
                        lookups: AtomicUsize::new(0),
                        delivered: delivered.clone(),
                    },
                )
                .name(DBUS_DEST)
                .build()
                .await
                .unwrap();
            for &expected_markup in expected {
                deliver.send(request.clone()).unwrap();
                let (summary, body, actions) = received.recv().await.unwrap();
                if expected_markup != Some(false) {
                    assert_eq!(summary, "Build &lt;b&gt;now&lt;/b&gt; &amp; later");
                    assert_eq!(body, "A &lt;b&gt;note&lt;/b&gt; &amp; B &amp;lt; · &lt;i&gt;main&lt;/i&gt;");
                    // Neither field carries markup: each parses as text only.
                    for (text, expected) in [(&summary, "Build <b>now</b> & later"), (&body, literal)] {
                        let markup = format!("<markup>{text}</markup>");
                        let parsed = roxmltree::Document::parse(&markup).unwrap();
                        let root = parsed.root_element();
                        assert!(root.children().all(|child| child.is_text()));
                        assert_eq!(root.text(), Some(expected));
                    }
                } else {
                    assert_eq!(summary, "Build <b>now</b> & later");
                    assert_eq!(body, literal);
                }
                let expected_actions: &[&str] = if expected_markup.is_some() { &["default", "Focus"] } else { &[] };
                assert_eq!(actions, expected_actions);
            }
            service.release_name(DBUS_DEST).await.unwrap();
        }
        drop(deliver);
        notifier.await.unwrap();
    })
    .await
    .expect("private-bus notification test timed out");
    daemon.kill().await.unwrap();
}

#[test]
fn volume_conversions_and_sound_lookup() {
    assert!((volume_to_db(100) - 0.0).abs() < 0.01);
    assert!((volume_to_db(50) - (-6.02)).abs() < 0.1);
    assert!((volume_to_db(141) - 2.98).abs() < 0.05);
    assert!((volume_to_db(200) - 6.02).abs() < 0.01);
    assert!((volume_to_db(0) - (-40.0)).abs() < 0.01);
    assert!((volume_to_linear(80) - 0.8).abs() < 0.001);
    assert!((volume_to_linear(141) - 1.41).abs() < 0.001);
    assert!((volume_to_linear(200) - 2.0).abs() < 0.001);
    // Nothing past the Mac's ceiling, whatever the field holds.
    assert!((volume_to_linear(250) - 2.0).abs() < 0.001);
    assert!((volume_to_db(250) - 6.02).abs() < 0.01);

    let dir = std::env::temp_dir().join(format!("rex-sound-lookup-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let stereo = dir.join("freedesktop/stereo");
    fs::create_dir_all(&stereo).unwrap();
    let bell = stereo.join("bell.oga");
    fs::write(&bell, b"stub").unwrap();
    let spec = sound_spec(ActivityKind::Done, SoundChoice::Default).unwrap();
    assert_eq!(find_sound_file(spec.file_stems, std::slice::from_ref(&dir)), Some(bell));
    let _ = fs::remove_dir_all(&dir);
}

/// Each name the Sound popup offers names a freedesktop sound-theme event,
/// and the names earlier versions offered keep playing what they played.
#[test]
fn every_offered_sound_maps_to_a_theme_event() {
    let expected = [
        (SoundChoice::Attention, "window-attention"),
        (SoundChoice::Warning, "dialog-warning"),
        (SoundChoice::Error, "dialog-error"),
        (SoundChoice::Success, "complete"),
        (SoundChoice::Ready, "message-new-instant"),
        (SoundChoice::Tap, "bell"),
    ];
    assert_eq!(SoundChoice::OFFERED.len(), expected.len());
    for (choice, event_id) in expected {
        assert!(SoundChoice::OFFERED.contains(&choice), "{} is not offered", choice.label());
        let spec = sound_spec(ActivityKind::Done, choice).unwrap();
        assert_eq!(spec.event_id, event_id);
        // Every event falls back to a bell rather than to silence.
        assert!(spec.file_stems.contains(&"bell"), "{} has no fallback", choice.label());
    }
    // Loading has no event for progress, so the popup does not offer it.
    assert!(!SoundChoice::ALL.iter().any(|c| c.label() == "Loading"));

    // Retired sound names stay playable and stay out of the popup.
    for choice in [SoundChoice::Default, SoundChoice::Subtle, SoundChoice::Chime, SoundChoice::Glass] {
        assert!(!SoundChoice::OFFERED.contains(&choice));
        assert!(sound_spec(ActivityKind::Done, choice).is_some());
    }
}

#[test]
fn pending_actions_keep_daemons_and_hosts_separate_and_are_consumed_once() {
    let mut pending = PendingMap::new();
    let a = NotificationTarget {
        source: WindowId::from(1),
        host: "/lab/a.sock".into(),
        session: "same-session".into(),
        block: Some("same-block".into()),
    };
    let b = NotificationTarget { host: "/lab/b.sock".into(), ..a.clone() };
    let first = (UniqueName::try_from(":1.1").unwrap(), 1);
    let second = (UniqueName::try_from(":1.2").unwrap(), 1);
    pending.insert(first.clone(), a.clone());
    pending.insert(second.clone(), b.clone());
    pending.set_token(&first, "token-a".into());
    pending.set_token(&second, "token-b".into());
    let activated = pending.take(&second).unwrap();
    assert_eq!(activated.target, b);
    assert_eq!(activated.token.as_deref(), Some("token-b"));
    assert!(pending.take(&second).is_none());
    let activated = pending.take(&first).unwrap();
    assert_eq!(activated.target, a);
    assert_eq!(activated.token.as_deref(), Some("token-a"));
    assert!(pending.order.is_empty());
    assert!(pending.entries.is_empty());
}

#[test]
fn tokens_do_not_outlive_the_notification_that_received_them() {
    let mut pending = PendingMap::new();
    let target = NotificationTarget {
        source: WindowId::from(1),
        host: "/lab/a.sock".into(),
        session: "session".into(),
        block: None,
    };
    let key = (UniqueName::try_from(":1.1").unwrap(), 1);
    pending.set_token(&key, "unknown".into());
    pending.insert(key.clone(), target.clone());
    assert!(pending.take(&key).unwrap().token.is_none());

    pending.insert(key.clone(), target.clone());
    pending.set_token(&key, "before-close".into());
    pending.take(&key);
    pending.set_token(&key, "after-close".into());
    pending.insert(key.clone(), target.clone());
    assert!(pending.take(&key).unwrap().token.is_none());

    pending.insert(key.clone(), target.clone());
    pending.set_token(&key, "before-replacement".into());
    pending.insert(key.clone(), target);
    pending.set_token(&key, String::new());
    assert!(pending.take(&key).unwrap().token.is_none());
}

#[test]
fn pending_map_evicts_oldest_past_cap() {
    let mut p = PendingMap::new();
    let target = |i| NotificationTarget {
        source: WindowId::from(0),
        host: "host".into(),
        session: format!("s{i}"),
        block: Some(format!("b{i}")),
    };
    let key = |id| (UniqueName::try_from(":1.1").unwrap(), id);
    let last = MAX_PENDING_ACTIONS as u32 + 5;
    for i in 1..=last {
        p.insert(key(i), target(i));
    }
    assert_eq!(p.entries.len(), MAX_PENDING_ACTIONS);
    assert!(p.take(&key(1)).is_none());
    let activated = p.take(&key(last)).unwrap();
    assert_eq!(activated.target, target(last));
    assert!(activated.token.is_none());
}
