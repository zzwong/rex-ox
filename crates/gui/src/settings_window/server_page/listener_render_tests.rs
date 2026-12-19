use super::*;
use crate::workspace::tests::with_test_workspace_then;
use rex_core::session::ServerStatus;

fn live(address: &str) -> ServerLiveLoad {
    ServerLiveLoad::Ready(Box::new(ServerLiveInfo {
        status: ServerStatus::parse(
            &json!({"listeners": [{"endpoint": "http://127.0.0.1:0", "addresses": [address]}]}),
        ),
        version: None,
        negotiated_revision: Some(25),
        whoami: None,
        installed: None,
        pairing: None,
    }))
}

#[::core::prelude::v1::test]
fn only_the_checked_build_started_after_the_launch_is_ours() {
    let launched = server_start::ssh::Launched::at(1796900000);
    let info = |version: &str, started_at: &str| ServerLiveInfo {
        status: ServerStatus::parse(&json!({"started_at": started_at})),
        version: Some(rex_core::session::ServerVersion::parse(&json!({"rex_version": version}))),
        negotiated_revision: Some(31),
        whoami: None,
        installed: None,
        pairing: None,
    };
    let after = "2026-12-10T10:53:21Z";
    assert_eq!(answered_after_launch(&info("1.0.1", after), "1.0.1", &launched), Answered::Ours);
    assert_eq!(answered_after_launch(&info("1.0.1", "2026-12-10T10:53:20Z"), "1.0.1", &launched), Answered::Ours);
    for (version, started_at) in
        [("1.0.2-snapshot.3099", after), ("", after), ("1.0.1", "2026-12-10T10:53:19Z"), ("1.0.1", "")]
    {
        assert_eq!(
            answered_after_launch(&info(version, started_at), "1.0.1", &launched),
            Answered::Other,
            "{version} {started_at}"
        );
    }
}

#[::core::prelude::v1::test]
fn running_requires_identity_and_session_count_on_the_status_reply() {
    for reply in [
        json!(null),
        json!([]),
        json!({}),
        json!({"pid": "42", "instance_id": "fixture", "session_count": 0}),
        json!({"pid": 42, "instance_id": " ", "session_count": 0}),
        json!({"pid": 42, "instance_id": "fixture"}),
    ] {
        let err = checked_status(&reply).unwrap_err();
        assert_eq!(ServerLiveLoad::from_error(&err).label(), "Status unknown");
    }
    assert!(checked_status(&json!({"pid": 42, "instance_id": "fixture", "session_count": 0})).is_ok());
}

#[::core::prelude::v1::test]
fn tailscale_starting_error_is_a_muted_notice_and_other_states_are_failures() {
    let status = |value: serde_json::Value| TailscaleStatus::parse(&value);
    assert_eq!(
        tailscale_error_footnote(&status(json!({"state": "starting", "error": "fixture notice"}))),
        Some(TailscaleErrorFootnote { text: "fixture notice".into(), danger: false })
    );
    assert_eq!(
        tailscale_error_footnote(&status(json!({"state": "disabled", "error": "fixture error detail"}))),
        Some(TailscaleErrorFootnote { text: "Tailscale error: fixture error detail".into(), danger: true })
    );
    assert_eq!(
        tailscale_error_footnote(&status(json!({"state": "needs_login", "error": "fixture error detail"}))),
        Some(TailscaleErrorFootnote { text: "Tailscale error: fixture error detail".into(), danger: true })
    );
    assert_eq!(tailscale_error_footnote(&status(json!({"state": "starting"}))), None);
}

#[::core::prelude::v1::test]
fn pair_device_address_depends_on_tailnet_and_certificate_not_local_pairing() {
    for (tailscale, expected) in [
        (json!({"state": "disabled"}), Err("Turn on Tailscale to pair another device.")),
        (json!({"state": "running", "https": {"state": "pending"}}), Err("Waiting for the tailnet HTTPS certificate.")),
        (
            json!({"state": "running", "https": {"state": "available", "url": "https://fixture.tail.test"}}),
            Ok("https://fixture.tail.test"),
        ),
    ] {
        let status = checked_status(&json!({
            "pid": 42, "instance_id": "fixture", "session_count": 0, "tailscale": tailscale,
            "pairing": {"state": "on", "request": {"code": "123456"}, "devices": [{"id": "fixture-device"}]}
        }))
        .unwrap();
        let mut local = ServerSnapshot::detect(Some("/fixture/server.sock"));
        sync_tailscale_snapshot(&mut local, status.tailscale.as_ref());
        assert_eq!(local.pairing.as_deref().map_err(|why| *why), expected);
        let mut remote = ServerSnapshot::detect(Some("https://fixture.test"));
        sync_tailscale_snapshot(&mut remote, status.tailscale.as_ref());
        assert_eq!(remote.pairing, Err(super::super::model::NOT_HERE));
    }
}

#[::core::prelude::v1::test]
fn details_render_and_toggle_never_connect_and_switch_discards_old_rows() {
    with_test_workspace_then(
        module_path!(),
        "details_render_and_toggle_never_connect_and_switch_discards_old_rows",
        true,
        |ws, cx| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            ws.update(cx, |ws, window, cx| ws.open_settings(Some(Section::General), window, cx)).unwrap();
            move |cx| {
                let settings = cx.windows().into_iter().find_map(|w| w.downcast::<SettingsWindow>()).unwrap();
                settings
                    .update(cx, |sw, _, cx| {
                        sw.server.local_endpoint = endpoint.clone();
                        sw.server_state.load = live("127.0.0.1:1111");
                        let theme = sw.theme.clone();
                        let before = sw.server_state.op_seq;
                        let _ = sw.render_server_page(&theme, cx);
                        sw.toggle_server_details(cx);
                        let _ = sw.render_server_page(&theme, cx);
                        assert!(sw.show_server_details);
                        assert_eq!(sw.server_state.op_seq, before);
                        let rows = reported_listeners(&sw.server_state.load).unwrap();
                        assert_eq!(ListenerRow::from_listener(&rows[0]).bound, "127.0.0.1:1111");

                        let report = sw.report.clone();
                        sw.set_server_context("unix:///fixture/new.sock", report, cx);
                        let shown = sw.report.server.clone();
                        let version =
                            rex_core::session::ServerVersion { rex_version: "fixture".into(), ..Default::default() };
                        sw.set_server_version(&endpoint, version.clone(), cx);
                        assert_eq!(sw.report.server, shown, "another endpoint cannot update the Developer report");
                        sw.set_server_version("/fixture/new.sock", version.clone(), cx);
                        assert_eq!(sw.report.server, Some(version), "the displayed endpoint can update its report");
                        let _ = sw.render_server_page(&theme, cx);
                        assert_eq!(sw.server_state.load, ServerLiveLoad::Unchecked);
                        sw.finish_server_check(
                            &endpoint,
                            sw.server_state.op_seq,
                            0,
                            0,
                            Err(anyhow::anyhow!("old host")),
                            cx,
                        );
                        assert_eq!(sw.server_state.load, ServerLiveLoad::Unchecked);
                        let endpoint = sw.server.local_endpoint.clone();
                        sw.server_state.load = live("127.0.0.1:2222");
                        sw.finish_server_check(&endpoint, before, 0, 0, Err(anyhow::anyhow!("older check")), cx);
                        let _ = sw.render_server_page(&theme, cx);
                        let [listener] = reported_listeners(&sw.server_state.load).unwrap() else {
                            panic!("expected only the new server's listener");
                        };
                        assert_eq!(ListenerRow::from_listener(listener).bound, "127.0.0.1:2222");

                        sw.server.local_endpoint = endpoint.clone();
                        sw.server_state.load = ServerLiveLoad::Unchecked;
                        sw.nav.push(Page::Section(Section::Server));
                        let before = sw.server_state.op_seq;
                        sw.server_connection_restored(&endpoint, cx);
                        assert_eq!(sw.server_state.op_seq, before);
                        assert_eq!(sw.server_state.load, ServerLiveLoad::Unchecked);
                    })
                    .unwrap();
                std::thread::sleep(std::time::Duration::from_millis(100));
                assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
            }
        },
    );
}
