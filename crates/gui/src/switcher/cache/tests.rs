use super::*;
use crate::switcher::tests::entry;

#[tokio::test]
async fn host_cache_honors_30s_ttl_retry_cancel_and_reconcile() {
    let mut cache = HostSessionCache::default();
    let t0 = Instant::now();
    let hosts = [("studio".to_owned(), "https://studio:8443".to_owned())];
    let valid = HashSet::from(["studio".to_owned()]);

    let probes = cache.hosts_to_probe_on_open(&hosts, t0);
    assert_eq!(probes.len(), 1);
    assert_eq!(cache.get("studio"), Some(&HostSessions::Loading));
    let dummy = tokio::spawn(std::future::pending::<()>());
    cache.register_task("studio".into(), probes[0].2, dummy);
    assert!(cache.apply_probe("studio", probes[0].2, Ok(vec![entry("s1", "work")]), &valid, t0));

    // Reopen within 30s reuses cache with zero new probe.
    assert!(cache.hosts_to_probe_on_open(&hosts, t0 + Duration::from_secs(10)).is_empty());

    // Stale reopen after 30s keeps sessions visible (`refreshing: true`) and probes again.
    let stale_probes = cache.hosts_to_probe_on_open(&hosts, t0 + HOST_CACHE_TTL);
    assert_eq!(stale_probes.len(), 1);
    assert!(matches!(cache.get("studio"), Some(HostSessions::Loaded { refreshing: true, .. })));
    let dummy2 = tokio::spawn(std::future::pending::<()>());
    cache.register_task("studio".into(), stale_probes[0].2, dummy2);

    // Closing cancels the background refresh while preserving cached sessions.
    cache.cancel_in_flight();
    assert!(!cache.is_probing("studio"));
    assert!(matches!(cache.get("studio"), Some(HostSessions::Loaded { refreshing: false, .. })));

    // Record a failure and confirm <30s reopen does not auto-retry, while Retry + >=30s do.
    let fail_req = cache.hosts_to_probe_on_open(&hosts, t0 + HOST_CACHE_TTL + Duration::from_secs(1))[0].2;
    cache.register_task("studio".into(), fail_req, tokio::spawn(std::future::pending::<()>()));
    let t_fail = t0 + Duration::from_secs(40);
    cache.apply_probe("studio", fail_req, Err(ProbeError::TimedOut), &valid, t_fail);
    assert!(matches!(cache.get("studio"), Some(HostSessions::Failed { error: ProbeError::TimedOut, .. })));
    assert!(cache.hosts_to_probe_on_open(&hosts, t_fail + Duration::from_secs(5)).is_empty());

    let retry_req = cache.prepare_retry("studio");
    assert_eq!(cache.get("studio"), Some(&HostSessions::Loading));
    cache.register_task("studio".into(), retry_req, tokio::spawn(std::future::pending::<()>()));
    cache.apply_probe("studio", retry_req, Err(ProbeError::ConnectionRefused), &valid, t_fail + Duration::from_secs(6));
    assert!(!cache.hosts_to_probe_on_open(&hosts, t_fail + Duration::from_secs(40)).is_empty());

    // Reconcile drops removed hosts.
    cache.reconcile_hosts(&HashSet::new());
    assert_eq!(cache.get("studio"), None);
}

#[::core::prelude::v1::test]
fn the_picker_does_not_probe_a_paused_or_disconnected_host() {
    use crate::settings::{HostIcon, RemoteHost, Settings};

    let _guard = crate::host_link::serialize();
    crate::host_link::clear();
    let remote = |id: &str, address: &str, paused| RemoteHost {
        id: id.into(),
        name: id.into(),
        address: address.into(),
        icon: HostIcon::Server,
        paused,
        home_key: None,
        allow_script_questions: false,
        script_questions_identity: None,
    };
    let settings = Settings {
        remote_hosts: vec![
            remote("ready", "https://ready.example.test", false),
            remote("paused", "https://paused.example.test", true),
            remote("away", "https://away.example.test", false),
        ],
        ..Settings::default()
    };
    crate::host_link::disconnect("https://away.example.test");

    let hosts = probe_hosts(&settings, "https://current.example.test", "/lab/local.sock");
    let addresses: Vec<_> = hosts.iter().map(|(_, address)| address.as_str()).collect();
    assert_eq!(addresses, ["/lab/local.sock", "https://ready.example.test"]);
    // Reconnecting puts the host back in the picker's one-shot probes.
    crate::host_link::reconnect("https://away.example.test");
    let hosts = probe_hosts(&settings, "https://current.example.test", "/lab/local.sock");
    assert!(hosts.iter().any(|(_, address)| address == "https://away.example.test"));
    crate::host_link::clear();
}

#[tokio::test]
async fn host_cache_transfer_and_direct_updates() {
    let mut cache = HostSessionCache::default();
    let t0 = Instant::now();
    let probes = cache.hosts_to_probe_on_open(&[("lab".into(), "https://lab:8443".into())], t0);
    cache.register_task("lab".into(), probes[0].2, tokio::spawn(std::future::pending::<()>()));

    // Direct set_loaded / set_failed abort in-flight tasks cleanly.
    // Keys are canonical addresses; a bare host is the HTTPS URL.
    cache.set_loaded("https://studio", vec![entry("s1", "api")], t0);
    cache.set_failed("lab", ProbeError::ConnectionRefused, t0);
    assert!(!cache.is_probing("lab"));
    assert!(matches!(cache.get("lab"), Some(HostSessions::Failed { error: ProbeError::ConnectionRefused, .. })));

    // Transferring to Studio drops Studio from non-current cache and seeds old Local sessions.
    let transferred = cache.transfer_for_host_switch(
        "/run/user/1000/rex/server.sock",
        Some(vec![entry("l1", "main")]),
        "studio",
        t0 + Duration::from_secs(2),
    );
    assert!(transferred.get("https://studio").is_none());
    assert!(matches!(
        transferred.get("/run/user/1000/rex/server.sock"),
        Some(HostSessions::Loaded { sessions, .. }) if sessions.len() == 1 && sessions[0].id == "l1"
    ));
    assert!(matches!(transferred.get("lab"), Some(HostSessions::Failed { error: ProbeError::ConnectionRefused, .. })));
}

#[tokio::test]
async fn cancel_host_aborts_probe_and_drops_entry() {
    let mut cache = HostSessionCache::default();
    let t0 = Instant::now();
    let staging_probe = cache.hosts_to_probe_on_open(&[("staging".into(), "https://staging:8443".into())], t0);
    cache.register_task("staging".into(), staging_probe[0].2, tokio::spawn(std::future::pending::<()>()));
    assert!(cache.is_probing("staging"));
    cache.cancel_host("staging");
    assert!(!cache.is_probing("staging"));
    assert!(cache.get("staging").is_none());
}
