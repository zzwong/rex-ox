use super::*;
use crate::workspace::{
    Attachment, ClosesWith, NotificationRaise,
    tests::{bootstrap_test_display, connect_test_peer, with_test_workspace},
};

fn pending_switch(
    ws: &mut Workspace,
    address: &str,
    target: session::HostTarget,
    intent: SwitchIntent,
) -> (u64, tokio::task::Id) {
    let seq = ws.switches.next_host_seq();
    let handle = ws.rt.spawn(std::future::pending());
    let task = handle.id();
    ws.connection_receipt.start_attempt(AttemptKey::Host(seq));
    ws.switches.host = Some(PendingHostSwitch {
        seq,
        address: address.into(),
        remote_control_host: None,
        target,
        intent,
        handle,
        sidebar_close: None,
        notification_raise: Some(NotificationRaise::Requested),
    });
    (seq, task)
}

#[::core::prelude::v1::test]
fn repeat_click_restores_sanitized_progress_without_restarting_preflight() {
    with_test_workspace(
        module_path!(),
        "repeat_click_restores_sanitized_progress_without_restarting_preflight",
        |workspace, app| {
            workspace
                .update(app, |ws, window, cx| {
                    let target = session::HostTarget::ExactTab {
                        id: "session".into(),
                        label: "Lab".into(),
                        window: "tab".into(),
                    };
                    let (seq, task) = pending_switch(
                        ws,
                        "https://lab.invalid/?secret=fixture/",
                        target.clone(),
                        SwitchIntent::Chosen,
                    );
                    ws.show_host_switch_progress(seq, "Lab");
                    ws.toast.as_mut().unwrap().start -= Duration::from_secs(1);
                    let start = ws.toast.as_ref().unwrap().start;
                    let repeat = |ws: &mut Workspace, close, window: &mut Window, cx: &mut Context<Workspace>| {
                        ws.switch_host_with_close(
                            "https://lab.invalid/?secret=fixture".into(),
                            "secret=fixture".into(),
                            target.clone(),
                            close,
                            window,
                            cx,
                        )
                    };
                    repeat(ws, None, window, cx);
                    assert_eq!(ws.toast.as_ref().unwrap().start, start);
                    for dismissed in [true, false] {
                        if dismissed {
                            ws.dismiss_toast(cx);
                        } else {
                            ws.toast("Other notice", true);
                        }
                        let close = Some(("session".into(), "tab".into()));
                        repeat(ws, close.clone(), window, cx);
                        let toast = ws.toast.as_ref().unwrap();
                        assert_eq!(toast.host_switch_seq, Some(seq));
                        assert_eq!(toast.text.as_ref(), "Connecting to https://lab.invalid…");
                        let pending = ws.switches.host.as_ref().unwrap();
                        assert_eq!((pending.seq, pending.handle.id()), (seq, task));
                        assert_eq!(pending.sidebar_close, close);
                        assert!(pending.notification_raise == Some(NotificationRaise::Requested));
                    }
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_non_ssh_pane_preflight_only_shows_progress_when_repeated() {
    with_test_workspace(
        module_path!(),
        "a_non_ssh_pane_preflight_only_shows_progress_when_repeated",
        |workspace, app| {
            let sockets = crate::test_socket::private_tempdir_in(std::path::Path::new("/var/tmp"));
            let address = sockets.path().join("lab.sock").to_str().unwrap().to_owned();
            workspace
                .update(app, |ws, window, cx| {
                    let target = session::HostTarget::ExactPane {
                        id: "session".into(),
                        label: "Lab".into(),
                        block: "pane".into(),
                    };
                    let seq =
                        ws.start_pre_flight_switch(address.clone(), "Lab".into(), target.clone(), SwitchIntent::Chosen);
                    assert!(ws.toast.is_none());
                    ws.switch_host_to(format!("unix://{address}"), "Lab".into(), target, window, cx);
                    assert_eq!(ws.toast.as_ref().unwrap().host_switch_seq, Some(seq));
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn repeat_new_tab_and_default_coalesce_without_promoting_fallback() {
    with_test_workspace(
        module_path!(),
        "repeat_new_tab_and_default_coalesce_without_promoting_fallback",
        |workspace, app| {
            workspace
                .update(app, |ws, window, cx| {
                    let new_tab =
                        |label: &str| session::HostTarget::NewTabIn { id: "session".into(), label: label.into() };
                    for (pending, chosen, intent) in [
                        (new_tab("Lab"), new_tab("Renamed"), SwitchIntent::Chosen),
                        (session::HostTarget::Default, session::HostTarget::Default, SwitchIntent::Automatic),
                    ] {
                        let (seq, task) = pending_switch(ws, "https://lab.invalid", pending, intent);
                        assert!(crate::host_link::disconnect("https://lab.invalid"));
                        ws.switch_host_to("https://LAB.invalid:443/".into(), "Lab".into(), chosen, window, cx);
                        assert!(!crate::host_link::is_disconnected("https://lab.invalid"));
                        let switch = ws.switches.host.as_ref().unwrap();
                        assert_eq!((switch.seq, switch.handle.id()), (seq, task));
                        assert!(switch.intent == intent);
                        assert_eq!(ws.toast.as_ref().unwrap().host_switch_seq, Some(seq));
                    }
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn repeat_click_does_not_restore_progress_during_transfer_exit_or_pause() {
    use crate::settings::{HostIcon, RemoteHost};
    with_test_workspace(
        module_path!(),
        "repeat_click_does_not_restore_progress_during_transfer_exit_or_pause",
        |workspace, app| {
            workspace
                .update(app, |ws, window, cx| {
                    let endpoint = "https://lab.invalid";
                    let target = session::HostTarget::Default;
                    ws.settings.remote_hosts.push(RemoteHost {
                        id: "lab".into(),
                        name: "Lab".into(),
                        address: endpoint.into(),
                        paused: true,
                        icon: HostIcon::Globe,
                        home_key: None,
                        allow_script_questions: false,
                        script_questions_identity: None,
                    });
                    pending_switch(ws, endpoint, target.clone(), SwitchIntent::Chosen);
                    ws.switch_host_to(endpoint.into(), "Lab".into(), target.clone(), window, cx);
                    assert!(ws.toast.as_ref().unwrap().host_switch_seq.is_none());
                    assert!(ws.toast.as_ref().unwrap().danger);

                    ws.settings.set_host_paused(endpoint, false);
                    let (seq, task) = pending_switch(ws, endpoint, target.clone(), SwitchIntent::Chosen);
                    ws.toast("Other notice", false);
                    ws.mark_test_transfer_exit(cx);
                    ws.switch_host_to(endpoint.into(), "Lab".into(), target, window, cx);
                    assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "Other notice");
                    let pending = ws.switches.host.as_ref().unwrap();
                    assert_eq!((pending.seq, pending.handle.id()), (seq, task));
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn launch_window_host_switch_leaves_last_session_unchanged() {
    assert_host_switch_last_session("launch_window_host_switch_leaves_last_session_unchanged", SwitchCase::Launch);
}

#[::core::prelude::v1::test]
fn ordinary_window_host_switch_saves_the_new_host_and_session() {
    assert_host_switch_last_session("ordinary_window_host_switch_saves_the_new_host_and_session", SwitchCase::Ordinary);
}

#[::core::prelude::v1::test]
fn launch_window_host_switch_then_reconnect_leaves_last_session_unchanged() {
    assert_host_switch_last_session(
        "launch_window_host_switch_then_reconnect_leaves_last_session_unchanged",
        SwitchCase::LaunchReconnect,
    );
}

#[::core::prelude::v1::test]
fn disconnect_during_a_host_switch_keeps_the_current_workspace() {
    assert_host_switch_last_session(
        "disconnect_during_a_host_switch_keeps_the_current_workspace",
        SwitchCase::DisconnectDuringSwitch,
    );
}

#[derive(PartialEq)]
enum SwitchCase {
    Ordinary,
    DisconnectDuringSwitch,
    Launch,
    LaunchReconnect,
}

fn assert_host_switch_last_session(name: &str, case: SwitchCase) {
    use crate::{
        last_session::{self, LastSession},
        settings::Settings,
    };
    use serde_json::json;

    with_test_workspace(module_path!(), name, move |handle, cx| {
        let launch_window = matches!(case, SwitchCase::Launch | SwitchCase::LaunchReconnect);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (ctl, events, _peer) = rt.block_on(connect_test_peer(&listener));
        let source = (case == SwitchCase::DisconnectDuringSwitch)
            .then(|| rt.block_on(crate::workspace::tests::test_control_peer()));
        let incoming = ctl.clone();
        let path = Settings::settings_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            json!({"remote_hosts": [{"id": "lab-beta", "name": "Lab Beta", "address": endpoint}]}).to_string(),
        )
        .unwrap();

        let previous = LastSession { server: "https://previous.example.invalid".into(), session_id: "previous".into() };
        last_session::store_at(&last_session::path().unwrap(), &previous).unwrap();
        let old = handle.entity(cx).unwrap().entity_id();
        let session_id = "shared-session";
        handle
            .update(cx, |ws, _, cx| {
                ws.rt = rt.handle().clone();
                ws.settings = Settings::load_from_path(&path);
                // Session IDs can match across hosts without carrying over the close rule.
                if let Some((source, _, _)) = &source {
                    crate::workspace::tests::bootstrap_test_control(ws, source.clone(), source.connection());
                    crate::workspace::tests::mark_test_attached(ws);
                }
                bootstrap_test_display(ws, session_id, ws.accepted_epoch());
                if launch_window {
                    ws.launch_window = true;
                    ws.closes_with_session = ClosesWith::Session { id: session_id.into(), block: Some("pane".into()) };
                }
                let seq = ws.switches.next_host_seq();
                ws.switches.host = Some(PendingHostSwitch {
                    seq,
                    address: endpoint.clone(),
                    remote_control_host: ws.settings.remote_control_source(&ws.local_server, &endpoint),
                    target: session::HostTarget::Default,
                    intent: SwitchIntent::Chosen,
                    handle: rt.spawn(std::future::pending()),
                    sidebar_close: None,
                    notification_raise: None,
                });
                if case == SwitchCase::DisconnectDuringSwitch {
                    assert!(crate::host_link::disconnect(&endpoint));
                    ws.host_links_changed(cx);
                }
                ws.on_msg(
                    Msg::HostSwitchReady {
                        seq,
                        host_name: "Lab Beta".into(),
                        attached: session::AttachedHost {
                            server: endpoint.clone(),
                            instance_id: None,
                            connection: ctl.connection(),
                            ctl,
                            events,
                            session_id: session_id.into(),
                            view: json!({"session_id": session_id, "revision": 1, "windows": []}),
                            sessions: vec![session::SessionEntry { id: session_id.into(), label: "Lab".into() }],
                            seq: 0,
                        },
                        list_at: Instant::now(),
                        attach_outcome: None,
                        folder_notice: None,
                    },
                    cx,
                );
            })
            .unwrap();
        let switched = handle.entity(cx).unwrap().entity_id();
        if let Some((source, _events, _peer)) = source {
            assert_eq!(switched, old);
            rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(2), incoming.wait_closed()).await.unwrap();
            });
            assert!(source.is_up());
            let ws = handle.read(cx).unwrap();
            assert_ne!(ws.endpoint(), endpoint);
            assert!(ws.current_control(source.connection()));
            assert!(ws.switches.host.is_none());
            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "Host “Lab Beta” is disconnected");
            assert!(crate::host_link::is_disconnected(&endpoint));
            assert_eq!(last_session::load().as_ref(), Some(&previous));
            return;
        }
        assert_ne!(switched, old);
        let ws = handle.read(cx).unwrap();
        assert_eq!(ws.endpoint(), endpoint);
        assert_eq!(ws.shown_id(), session_id);
        assert_eq!(ws.closes_with_session, ClosesWith::Never);
        let next = LastSession { server: endpoint.clone(), session_id: session_id.into() };
        assert_eq!(last_session::load().as_ref(), Some(if launch_window { &previous } else { &next }));
        if case != SwitchCase::LaunchReconnect {
            return;
        }

        assert!(crate::host_link::disconnect(&endpoint));
        handle.update(cx, |ws, _, cx| ws.host_links_changed(cx)).unwrap();
        assert!(matches!(handle.read(cx).unwrap().status(), Link::Disconnected { .. }));
        let (ctl, events, _reconnected_peer) = rt.block_on(connect_test_peer(&listener));
        handle.update(cx, |ws, window, cx| ws.reconnect_host(window, cx)).unwrap();
        assert_ne!(handle.entity(cx).unwrap().entity_id(), switched);
        handle
            .update(cx, |ws, _, cx| {
                let pending = ws.pending_attach.as_ref().unwrap();
                assert_eq!(
                    pending.target(),
                    Some(attach_failure::RetryTarget::Original(Opening::Restore(session_id.into())))
                );
                ws.on_msg(
                    Msg::Attached {
                        id: pending.active_id().unwrap(),
                        attachment: Attachment {
                            quick: None,
                            connection: ctl.connection(),
                            ctl,
                            events,
                            session_id: session_id.into(),
                            view: json!({"session_id": session_id, "revision": 1, "windows": []}),
                            sessions: vec![session::SessionEntry { id: session_id.into(), label: "Lab".into() }],
                            seq: 0,
                            list_at: Instant::now(),
                            instance_id: None,
                        },
                        notice: None,
                        attach_outcome: None,
                    },
                    cx,
                );
                assert_eq!(ws.endpoint(), endpoint);
                assert_eq!(ws.shown_id(), session_id);
                assert_eq!(ws.closes_with_session, ClosesWith::Never);
                assert_eq!(last_session::load(), Some(previous));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn host_switch_error_toasts_are_sanitized_and_specific() {
    use rex_core::{control::ProbeError, session::HostSwitchError};

    assert_eq!(
        host_switch_error_toast(
            "Studio",
            &HostSwitchError::SessionGone { label: "ephemeral".into(), refreshed_sessions: None }
        ),
        "Session “ephemeral” on Studio no longer exists"
    );
    assert_eq!(
        host_switch_error_toast("Staging", &HostSwitchError::Connect(ProbeError::ConnectionRefused)),
        "Could not connect to Staging: Connection refused"
    );
    assert_eq!(
        host_switch_error_toast("Studio", &HostSwitchError::Connect(ProbeError::AuthRequired)),
        "Could not connect to Studio: Authentication required"
    );
    assert_eq!(
        host_switch_error_toast("Studio", &HostSwitchError::Connect(ProbeError::UntrustedHostKey)),
        "Could not connect to Studio: Host key not trusted"
    );
    assert_eq!(host_switch_error_toast("Lab", &HostSwitchError::CreateFailed), "Could not create session on Lab");
    assert_eq!(
        host_switch_error_toast("Lab", &HostSwitchError::OpenCreatedSessionFailed),
        "Session created on Lab, but could not open it"
    );
    assert_eq!(host_switch_error_toast("Lab", &HostSwitchError::AttachFailed), "Could not open session on Lab");
}

#[::core::prelude::v1::test]
fn ssh_keep_addresses_include_first_visits_but_not_paused_or_removed_destinations() {
    use crate::settings::{HostIcon, RemoteHost, Settings};
    let remote = |address: &str, paused| RemoteHost {
        id: address.to_owned(),
        name: address.to_owned(),
        address: address.to_owned(),
        icon: HostIcon::Globe,
        paused,
        home_key: None,
        allow_script_questions: false,
        script_questions_identity: None,
    };
    let settings = Settings {
        remote_hosts: vec![remote("ssh://new", false), remote("ssh://paused", true)],
        ..Settings::default()
    };
    let addresses = |active, pending| ssh_window_addresses(active, pending, "/local", &settings);
    assert_eq!(addresses(Some("ssh://current"), Some(" ssh://NEW ")), [Some("ssh://current"), Some("ssh://NEW")]);
    assert_eq!(addresses(None, Some("ssh://NEW")), [None, Some("ssh://NEW")]);
    assert_eq!(addresses(Some("ssh://current"), Some("ssh://paused")), [Some("ssh://current"), None]);
    assert_eq!(addresses(None, Some("ssh://removed")), [None, None]);
    assert_eq!(addresses(Some("/local"), None), [None, None]);
}
