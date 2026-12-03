use super::{host_switch_error_toast, ssh_window_addresses};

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
