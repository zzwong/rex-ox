//! Exercises server metadata and settings parsing with synthetic replies.

use super::*;

#[test]
fn server_version_reads_the_fields() {
    let reply = json!({
        "rex_version": "0.1.0-snapshot.2683",
        "platform": "linux_amd64",
        "commit": "8d139115",
        "built_at": "2026-11-26T04:25:30Z",
        "dirty": false,
        "api_revision": 25,
        "api_min_revision": 21
    });
    let v = ServerVersion::parse(&reply);
    assert_eq!(v.rex_version, "0.1.0-snapshot.2683");
    assert_eq!(v.platform, "linux_amd64");
    assert_eq!(v.commit, "8d139115");
    assert_eq!(v.api_revision, 25);
    assert_eq!(v.api_min_revision, 21);
    assert_eq!(ServerVersion::parse(&json!({"api_revision":25})).api_min_revision, 0);
    assert_eq!(ServerVersion::parse(&json!({})), ServerVersion::default());
}

#[test]
fn local_device_pairing_is_not_projected_into_server_status() {
    let baseline = json!({
        "pid": 42, "instance_id": "fixture", "session_count": 1,
        "tailscale": {"state": "disabled"}, "listeners": [{"addresses": ["127.0.0.1:4210"]}],
    });
    let status = ServerStatus::parse(&baseline);
    for pairing in [
        json!({"state": "off"}),
        json!({"state": "starting", "error": "fixture-only detail"}),
        json!({"state": "future-state", "request": {"device_id": "device-fixture", "code": "123456"},
               "devices": [{"id": "device-other", "name": "Fixture Tablet", "connected": true}]}),
    ] {
        let mut extended = baseline.clone();
        extended["pairing"] = pairing;
        assert_eq!(ServerStatus::parse(&extended), status);
    }
}

#[test]
fn network_plugins_are_not_projected_into_server_status() {
    let baseline = json!({
        "pid": 42, "instance_id": "fixture", "session_count": 1,
        "tailscale": {"state": "needs_login", "auth_url": "https://login.example.invalid/a/1"},
        "listeners": [{"addresses": ["127.0.0.1:4210"]}],
    });
    let status = ServerStatus::parse(&baseline);
    for plugins in [
        json!([{"network": "lab", "addresses": ["lab://alpha"], "state": "needs_login",
                "auth_url": "https://login.example.invalid/a/2"}]),
        json!([{"network": "lab", "addresses": ["lab://alpha"], "state": "running", "address": "alpha.example.invalid",
                "error": "lab://beta: fixture-only detail"},
               {"network": "beta", "addresses": [], "state": "starting"},
               {"network": "gamma", "addresses": ["gamma://home"], "state": "failed", "error": "fixture-only detail"},
               {"network": "delta", "state": "future-state"}]),
    ] {
        let mut extended = baseline.clone();
        extended["network_plugins"] = plugins;
        assert_eq!(ServerStatus::parse(&extended), status);
    }
}

#[test]
fn device_policy_rules_are_not_projected_into_server_status() {
    let baseline = json!({
        "pid": 42, "instance_id": "fixture", "session_count": 1,
        "listeners": [{"endpoint": "unix:///fixture/server.sock", "transport": "unix", "primary": true}],
    });
    let status = ServerStatus::parse(&baseline);
    for rule in [
        json!({"allowed": true}),
        json!({"allowed": false, "cause": "key", "key": "allow_network_plugins", "reason": "fixture-only detail"}),
        json!({"allowed": false}),
    ] {
        let mut extended = baseline.clone();
        extended["device_policy"] = json!({"managed": true, "managed_by": "Lab Alpha", "network_plugins": rule,
                                           "restart_required": [], "pairing": {"allowed": true}});
        assert_eq!(ServerStatus::parse(&extended), status);
    }
}

#[test]
fn whoami_preserves_paired_identity_without_mapping_it_to_unix() {
    let identity = ServerWhoami::parse(&json!({
        "principal": {"kind": "paired_device", "transport": "pairing", "display": "Fixture Tablet"}
    }));
    assert_eq!(identity.principal_kind, "paired_device");
    assert_eq!(identity.transport, "pairing");
    assert_eq!(identity.display, "Fixture Tablet");
    assert_eq!(identity.account, None);
}

#[test]
fn parses_server_status_tailscale_states_and_whoami() {
    let status = ServerStatus::parse(&json!({
        "pid": 1234,
        "instance_id": "inst-1",
        "host_id": "host-1",
        "started_at": "2026-11-23T12:00:00Z",
        "exit_empty": false,
        "session_count": 3,
        "api_revision": 24,
        "api_min_revision": 0,
        "config": {"generation": 4, "hash": "abcd"},
        "tailscale": {
            "state": "running",
            "dns_name": "devbox.tail1234.ts.net",
            "account": {"login_name": "fixture-pilot@example.test"},
            "tailnet_name": "Fixture Fleet",
            "allow_tailnet_members": false,
            "tags": ["tag:rex"],
            "https": {"state": "available", "url": "https://devbox.tail1234.ts.net"}
        }
    }));
    assert_eq!(status.pid, 1234);
    assert_eq!(status.session_count, 3);
    assert_eq!(status.config_generation, 4);
    let ts = status.tailscale.as_ref().unwrap();
    assert_eq!(ts.state, TailscaleState::Running);
    assert!(ts.is_enabled());
    assert!(ts.limit_access());
    assert_eq!(ts.short_hostname(), Some("devbox"));
    assert_eq!(ts.account_login.as_deref(), Some("fixture-pilot@example.test"));
    assert_eq!(ts.tags, vec!["tag:rex".to_owned()]);
    assert_eq!(ts.reachable_url().as_deref(), Some("https://devbox.tail1234.ts.net"));
    assert_eq!(ts.pairing_url().as_deref(), Ok("https://devbox.tail1234.ts.net"));

    // API r9 unknown state/https fallbacks.
    let future = TailscaleStatus::parse(&json!({
        "state": "future_state",
        "allow_tailnet_members": true,
        "https": {"state": "warming"}
    }));
    assert_eq!(future.state, TailscaleState::Starting);
    assert_eq!(future.reported_state(), None);
    assert_eq!(TailscaleStatus::parse(&json!({})).reported_state(), None);
    assert_eq!(TailscaleStatus::parse(&json!({"state": "starting"})).reported_state(), Some(TailscaleState::Starting));
    assert!(!future.limit_access());
    assert_eq!(future.https.as_ref().unwrap().state, TailscaleHttpsState::Pending);
    assert_eq!(TailscaleState::parse("disabled"), TailscaleState::Disabled);
    assert_eq!(TailscaleState::parse("needs_login"), TailscaleState::NeedsLogin);
    assert_eq!(TailscaleState::parse("needs_machine_approval"), TailscaleState::NeedsMachineApproval);

    let whoami = ServerWhoami::parse(&json!({
        "principal": {"kind": "peer", "transport": "unix", "display": "uid 1000"},
        "account": "fixture-pilot"
    }));
    assert_eq!(whoami.principal_kind, "peer");
    assert_eq!(whoami.transport, "unix");
    assert_eq!(whoami.display, "uid 1000");
    assert_eq!(whoami.account.as_deref(), Some("fixture-pilot"));
}

#[test]
fn server_status_preserves_reported_listeners_and_allows_missing_fields() {
    let status = ServerStatus::parse(&json!({
        "listeners": [
            {
                "endpoint": "http://127.0.0.1:0",
                "transport": "future-transport",
                "addresses": ["127.0.0.1:8096", "[::1]:0", null]
            },
            {"transport": "unix"},
            {"endpoint": 42, "transport": null, "addresses": "not a list"},
            null
        ]
    }));
    let [first, second, third] = status.listeners.as_slice() else { panic!("expected three listeners") };
    assert_eq!(first.endpoint.as_deref(), Some("http://127.0.0.1:0"));
    assert_eq!(first.transport.as_deref(), Some("future-transport"));
    assert_eq!(first.addresses, ["127.0.0.1:8096", "[::1]:0"]);
    assert_eq!(second, &ServerListener { transport: Some("unix".into()), ..Default::default() });
    assert_eq!(third, &ServerListener::default());

    for reply in [json!({}), json!({"listeners": null}), json!({"listeners": {}})] {
        assert!(ServerStatus::parse(&reply).listeners.is_empty());
    }
}

#[test]
fn validates_tailscale_hostnames_and_client_labels() {
    assert_eq!(validate_tailscale_hostname(" studio-01 ").unwrap(), "studio-01");
    assert!(validate_tailscale_hostname("").is_err());
    assert!(validate_tailscale_hostname("-bad").is_err());
    assert!(validate_tailscale_hostname("bad-").is_err());
    assert!(validate_tailscale_hostname("bad.name").is_err());
    assert!(validate_tailscale_hostname(&"a".repeat(64)).is_err());

    assert_eq!(validate_client_label("  Framework Laptop ").unwrap(), "Framework Laptop");
    assert_eq!(validate_client_label("   ").unwrap(), "");
    assert!(validate_client_label("bad\nline").is_err());
    assert!(validate_client_label(&"x".repeat(65)).is_err());
}

#[test]
fn pairing_waits_for_tailscale_and_its_certificate() {
    let ts = |v: Value| TailscaleStatus::parse(&v);
    assert!(ts(json!({"state": "disabled"})).pairing_url().unwrap_err().contains("Turn on"));
    assert!(ts(json!({"state": "needs_login"})).pairing_url().unwrap_err().contains("isn't connected"));
    let pending = ts(json!({"state": "running", "dns_name": "a.b.ts.net", "https": {"state": "pending"}}));
    assert_eq!(pending.reachable_url().as_deref(), Some("https://a.b.ts.net"));
    assert!(pending.pairing_url().unwrap_err().contains("certificate"));
    let ready = ts(json!({"state": "running", "https": {"state": "available", "url": "https://a.b.ts.net"}}));
    assert_eq!(ready.pairing_url().as_deref(), Ok("https://a.b.ts.net"));
}
