use super::*;
use crate::workspace::{NotificationRaise, tests::with_test_workspace};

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
                        ws.switch_host_to("https://LAB.invalid:443/".into(), "Lab".into(), chosen, window, cx);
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
