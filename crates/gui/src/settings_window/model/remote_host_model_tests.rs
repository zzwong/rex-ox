use super::*;

#[::core::prelude::v1::test]
fn bare_host_status_keeps_the_full_failure_detail_beside_the_offline_badge() {
    let detail = "host.example.test did not answer over HTTPS on port 443 or 7297, or over HTTP on port 7297.";
    for can_retry in [false, true] {
        let status = RemoteHostStatus::BareHostOffline { message: detail.into(), can_retry };
        assert_eq!(status.badge().0, "Offline");
        assert_eq!(status.failure_detail(), Some(detail));
        assert_eq!(host_inline_action(false, &status), can_retry.then_some(HostAction::Retry));
    }
}

#[test]
fn active_windows_for_host_counts_non_paused_matching_windows_and_cli_flag() {
    let windows = [
        ("http://studio:8443", false, false),
        ("http://studio:8443/", false, true),
        ("http://studio:8443", true, true),
        ("http://lab:8443", false, false),
    ];
    assert_eq!(active_windows_for_host(windows, "http://studio:8443"), (2, true));
    assert_eq!(active_windows_for_host(windows, "http://lab:8443"), (1, false));
    assert_eq!(active_windows_for_host(windows, "http://other:8443"), (0, false));
}

#[::core::prelude::v1::test]
fn remote_host_status_badges_match_expected_labels() {
    use crate::integrations::RollupTone;
    assert_eq!(RemoteHostStatus::Connected.badge(), ("Connected".into(), RollupTone::Ok));
    assert_eq!(RemoteHostStatus::Connecting.badge(), ("Connecting…".into(), RollupTone::Warn));
    assert_eq!(RemoteHostStatus::Paused.badge(), ("Paused".into(), RollupTone::Muted));
    assert_eq!(RemoteHostStatus::Disconnected.badge(), ("Disconnected".into(), RollupTone::Muted));
    assert_eq!(RemoteHostStatus::Ready { sessions: 0 }.badge(), ("Ready · 0 sessions".into(), RollupTone::Ok));
    assert_eq!(RemoteHostStatus::Ready { sessions: 1 }.badge(), ("Ready · 1 session".into(), RollupTone::Ok));
    assert_eq!(RemoteHostStatus::Ready { sessions: 3 }.badge(), ("Ready · 3 sessions".into(), RollupTone::Ok));
    assert_eq!(
        RemoteHostStatus::Offline("Connection refused".into()).badge(),
        ("Offline · Connection refused".into(), RollupTone::Error)
    );
}

#[::core::prelude::v1::test]
fn a_middle_host_disables_reconnect_and_omits_retry() {
    use HostAction::*;
    assert_eq!(
        host_menu(1, 3, false, false, &RemoteHostStatus::Ready { sessions: 2 }),
        [
            Some((Edit, true)),
            Some((Pause, true)),
            None,
            Some((Reconnect, false)),
            Some((Disconnect, true)),
            None,
            Some((CopyAddress, true)),
            None,
            Some((MoveUp, true)),
            Some((MoveDown, true)),
            None,
            Some((Remove, true)),
        ]
    );
    assert_eq!(host_inline_action(false, &RemoteHostStatus::Ready { sessions: 2 }), None);
    assert_eq!(host_inline_action(false, &RemoteHostStatus::Connecting), None);
}

#[::core::prelude::v1::test]
fn moves_are_greyed_at_the_ends_of_the_list() {
    let enabled =
        |i, n, action| host_menu(i, n, false, false, &RemoteHostStatus::Connected).contains(&Some((action, true)));
    assert!(!enabled(0, 3, HostAction::MoveUp) && enabled(0, 3, HostAction::MoveDown));
    assert!(enabled(2, 3, HostAction::MoveUp) && !enabled(2, 3, HostAction::MoveDown));
    assert!(!enabled(0, 1, HostAction::MoveUp) && !enabled(0, 1, HostAction::MoveDown));
}

#[::core::prelude::v1::test]
fn an_offline_host_offers_retry_inline_and_in_its_menu() {
    let offline = RemoteHostStatus::Offline("Host unreachable".into());
    let rows = host_menu(0, 2, false, false, &offline);
    assert_eq!(
        &rows[..3],
        [Some((HostAction::Edit, true)), Some((HostAction::Pause, true)), Some((HostAction::Retry, true))]
    );
    assert_eq!(host_inline_action(false, &offline), Some(HostAction::Retry));
    assert!(rows.contains(&Some((HostAction::Reconnect, false))));
}

#[::core::prelude::v1::test]
fn a_paused_host_offers_resume_and_never_retry() {
    for status in [RemoteHostStatus::Paused, RemoteHostStatus::Offline("Timed out".into())] {
        let rows = host_menu(0, 2, true, false, &status);
        assert!(rows.contains(&Some((HostAction::Resume, true))));
        assert!(!rows.iter().flatten().any(|(a, _)| matches!(a, HostAction::Pause | HostAction::Retry)));
        assert_eq!(host_inline_action(true, &status), Some(HostAction::Resume));
    }
}

#[::core::prelude::v1::test]
fn removing_says_whom_it_reaches() {
    assert_eq!(HostOrigin::of(false, false), HostOrigin::Local);
    assert_eq!(HostOrigin::of(false, true), HostOrigin::Local);
    assert_eq!(HostOrigin::of(true, false), HostOrigin::Shared);
    assert_eq!(HostOrigin::of(true, true), HostOrigin::InitLua);
    let local = remove_host_detail(HostOrigin::Local);
    assert!(local.contains("this computer only") && !local.contains("every computer"));
    let shared = remove_host_detail(HostOrigin::Shared);
    assert!(shared.contains("every computer that follows"));
    let declared = remove_host_detail(HostOrigin::InitLua);
    assert!(declared.contains("every computer that follows") && declared.contains("init.lua isn't changed"));
}

#[::core::prelude::v1::test]
fn remove_comes_last_and_is_the_one_destructive_row() {
    let rows = host_menu(0, 1, false, false, &RemoteHostStatus::Connected);
    assert_eq!(rows.last(), Some(&Some((HostAction::Remove, true))));
    assert_eq!(rows.iter().flatten().filter(|(a, _)| a.destroys()).count(), 1);
}

#[::core::prelude::v1::test]
fn a_disconnected_host_offers_reconnect_and_not_disconnect() {
    use HostAction::*;
    let rows = host_menu(0, 2, false, true, &RemoteHostStatus::Disconnected);
    assert!(rows.contains(&Some((Reconnect, true))));
    // Disconnect stays in the menu, greyed, as the moves do at the ends.
    assert!(rows.contains(&Some((Disconnect, false))));
    assert!(!rows.contains(&Some((Disconnect, true))));
    for disconnected in [false, true] {
        let paused = host_menu(0, 2, true, disconnected, &RemoteHostStatus::Paused);
        assert!(!paused.iter().flatten().any(|(a, on)| *on && matches!(a, Reconnect | Disconnect)));
    }
}

#[::core::prelude::v1::test]
fn a_rows_caption_is_worded_for_the_kind_of_address() {
    assert_eq!(host_row_caption("rex.tail1234.ts.net:8443"), "rex.tail1234.ts.net:8443");
    assert_eq!(host_row_caption("https://studio.local/"), "https://studio.local");
    assert_eq!(host_row_caption("ssh://you@studio.local:7297"), "you@studio.local:7297");
    assert_eq!(host_row_caption("unix:///var/tmp/lab/rex-run/server.sock"), "/var/tmp/lab/rex-run/server.sock");
    assert_eq!(host_row_caption("/var/tmp/lab/rex-run/server.sock"), "/var/tmp/lab/rex-run/server.sock");
}

#[::core::prelude::v1::test]
fn the_sheet_names_the_way_it_reaches_the_kind_of_address() {
    assert_eq!(address_kind("rex.tail1234.ts.net:8443"), HostAddressKind::Network);
    assert_eq!(address_kind("ssh://you@studio"), HostAddressKind::Ssh);
    assert_eq!(address_kind("unix:///run/user/1000/rex/server.sock"), HostAddressKind::Socket);
    for (address, opening) in [
        ("rex.tail1234.ts.net:8443", "This app reaches this host over the network."),
        ("ssh://you@studio", "This app reaches this host through an SSH login."),
        ("unix:///run/user/1000/rex/server.sock", "This app reaches this host over a socket path on this computer."),
    ] {
        assert_eq!(
            host_sheet_subtitle(address),
            format!("{opening} Switching to it reopens the window on its sessions."),
            "{address}"
        );
    }
}
