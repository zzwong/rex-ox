use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

use futures_util::{SinkExt, StreamExt};
use tokio::net::UnixListener;
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
};

use super::*;
use crate::control::{API_MIN_REVISION, API_REVISION};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(format!("/var/tmp/rex-hosts-test-{}-{name}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn sock(&self) -> String {
        self.0.join("secret-host.sock").to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn welcome_frame() -> Value {
    json!({
        "type": "welcome",
        "protocol": crate::control::CONTROL_SUBPROTOCOL,
        "api_revision": API_REVISION,
        "api_min_revision": API_MIN_REVISION,
        "api_server_revision": API_REVISION,
        "client": {"id": "c-1", "resumed": false}
    })
}

#[test]
fn resolve_home_from_env_file_local_and_malformed() {
    let local = "/var/tmp/local.sock";
    let file = PathBuf::from("/var/tmp/state/rex/home.json");

    // Local default when neither REX_HOME nor home.json exists.
    assert_eq!(
        resolve_home_from(None, Some(file.clone()), None, local),
        HomeResolution::Configured {
            source: HomeSource::Local,
            endpoint: local.to_owned(),
            label: None,
            host_id: None,
        }
    );

    // NotFound IO error falls back silently to Local.
    assert_eq!(
        resolve_home_from(None, Some(file.clone()), Some(Err(std::io::Error::from(ErrorKind::NotFound))), local,),
        HomeResolution::Configured {
            source: HomeSource::Local,
            endpoint: local.to_owned(),
            label: None,
            host_id: None,
        }
    );

    // Valid home.json resolves Configured with metadata.
    let valid_json = r#"{"version":1,"endpoint":"https://home.ts.net","label":"Home A","host_id":"srv-1"}"#;
    assert_eq!(
        resolve_home_from(None, Some(file.clone()), Some(Ok(valid_json.to_owned())), local),
        HomeResolution::Configured {
            source: HomeSource::File(file.clone()),
            endpoint: "https://home.ts.net".to_owned(),
            label: Some("Home A".to_owned()),
            host_id: Some("srv-1".to_owned()),
        }
    );

    // REX_HOME overrides valid home.json.
    assert_eq!(
        resolve_home_from(Some("ssh://home-box"), Some(file.clone()), Some(Ok(valid_json.to_owned())), local,),
        HomeResolution::Configured {
            source: HomeSource::Env,
            endpoint: "ssh://home-box".to_owned(),
            label: None,
            host_id: None,
        }
    );

    // Malformed REX_HOME reports Malformed without leaking raw scheme details and falls back.
    let bad_env = resolve_home_from(Some("ftp://secret.internal"), Some(file.clone()), None, local);
    assert!(matches!(
        &bad_env,
        HomeResolution::Malformed { source: HomeSource::Env, reason, fallback_local }
            if fallback_local == local && !reason.contains("secret.internal")
    ));

    // Malformed home.json (bad JSON or unsupported version) reports Malformed.
    let bad_json = resolve_home_from(None, Some(file.clone()), Some(Ok("{not json".into())), local);
    assert!(matches!(bad_json, HomeResolution::Malformed { source: HomeSource::File(_), .. }));
    let bad_ver = resolve_home_from(
        None,
        Some(file),
        Some(Ok(r#"{"version":2,"endpoint":"https://secret.ts.net"}"#.into())),
        local,
    );
    assert!(matches!(
        &bad_ver,
        HomeResolution::Malformed { source: HomeSource::File(_), reason, .. }
            if reason.contains('2') && !reason.contains("secret.ts.net")
    ));
}

#[test]
fn build_put_payload_preserves_unknown_fields_and_extra_endpoints_and_drops_server_managed() {
    let existing = json!({
        "id": "host:studio",
        "label": "Old Studio",
        "endpoints": ["https://old.ts.net", "https://backup.ts.net", "ssh://studio"],
        "icon": "server",
        "host_id": "srv-studio",
        "added_from": "laptop",
        "updated_at": "2026-11-24T00:00:00Z",
        "source": "init.lua",
        "custom_tag": "preserve-me",
        "nested": {"flag": true}
    });
    let out = build_put_payload(
        Some((&existing, "https://old.ts.net")),
        Some("host:studio"),
        "New Studio",
        "https://new.ts.net",
        Some("cloud"),
        Some("ignored-on-edit"),
    );
    assert_eq!(out["id"], "host:studio");
    assert_eq!(out["label"], "New Studio");
    assert_eq!(out["endpoints"], json!(["https://new.ts.net", "https://backup.ts.net", "ssh://studio"]));
    assert_eq!(out["icon"], "cloud");
    assert_eq!(out["host_id"], "srv-studio");
    assert_eq!(out["added_from"], "laptop");
    assert_eq!(out["custom_tag"], "preserve-me");
    assert_eq!(out["nested"], json!({"flag": true}));
    assert!(out.get("source").is_none());
    assert!(out.get("updated_at").is_none());

    let fresh = build_put_payload(None, None, "Gamma", "https://gamma.ts.net", Some("globe"), Some("rex-gui"));
    assert!(fresh.get("id").is_none());
    assert_eq!(fresh["label"], "Gamma");
    assert_eq!(fresh["endpoints"], json!(["https://gamma.ts.net"]));
    assert_eq!(fresh["added_from"], "rex-gui");
}

#[test]
fn check_home_endpoint_rejects_unix_and_ssh_userinfo() {
    assert_eq!(check_home_endpoint("https://studio.ts.net"), Ok(()));
    assert_eq!(check_home_endpoint("ssh://studio"), Ok(()));
    assert_eq!(check_home_endpoint("ssh://studio:2222"), Ok(()));
    assert_eq!(check_home_endpoint("/run/user/1000/rex/server.sock"), Err(HomeEndpointIssue::UnixSocket));
    assert_eq!(check_home_endpoint("unix:///tmp/rex.sock"), Err(HomeEndpointIssue::UnixSocket));
    assert_eq!(check_home_endpoint("ssh://fixture-pilot@studio.invalid"), Err(HomeEndpointIssue::SshUserInfo));
    assert_eq!(check_home_endpoint("https://fixture-pilot@studio.example.test"), Err(HomeEndpointIssue::UrlUserInfo));
}

#[test]
fn keeps_a_shared_host_with_only_refused_endpoints_visible_for_repair() {
    let refused = "https://fixture.invalid?token=SYNTHETIC_QUERY";
    let valid = "https://studio.example.test";
    let home = "https://home.example.test";
    let mut host = parse_server_host(&json!({"id":"lab", "label":"Lab", "endpoints":[refused]})).unwrap();
    let visible = |host| merge_server_host_lists(home, home, &[host], None);
    assert_eq!(visible(host.clone())[0].primary_endpoint, refused);
    host.endpoints.push(valid.into());
    assert_eq!(visible(host)[0].primary_endpoint, valid);
}

#[test]
fn merge_server_host_lists_local_wins_on_label_collision_and_skips_missing_unix_endpoint() {
    let tmp = TempDir::new("unix-pick");
    let existing_sock = tmp.sock();
    std::fs::write(&existing_sock, "").unwrap();
    let missing_sock = tmp.0.join("missing.sock").to_string_lossy().into_owned();

    let home_hosts = vec![
        ServerHost {
            id: "h-studio".into(),
            label: "Studio".into(),
            endpoints: vec![format!("unix://{missing_sock}"), "https://studio-home.ts.net".into()],
            icon: Some("server".into()),
            host_id: None,
            added_from: None,
            updated_at: Some("t1".into()),
            source: None,
            raw: json!({"id": "h-studio"}),
        },
        ServerHost {
            id: "h-lab".into(),
            label: "Lab".into(),
            endpoints: vec![format!("unix://{missing_sock}"), "ssh://lab".into()],
            icon: Some("cloud".into()),
            host_id: None,
            added_from: None,
            updated_at: None,
            source: None,
            raw: json!({"id": "h-lab"}),
        },
        ServerHost {
            id: "h-empty".into(),
            label: "Empty".into(),
            endpoints: vec![],
            icon: None,
            host_id: None,
            added_from: None,
            updated_at: None,
            source: None,
            raw: json!({"id": "h-empty"}),
        },
    ];

    let local_hosts = vec![ServerHost {
        id: "l-studio".into(),
        label: "studio".into(),
        endpoints: vec![format!("unix://{existing_sock}"), "https://studio-local.ts.net".into()],
        icon: Some("laptop".into()),
        host_id: None,
        added_from: None,
        updated_at: Some("t2".into()),
        source: Some("init.lua".into()),
        raw: json!({"id": "l-studio"}),
    }];

    let merged = merge_server_host_lists(
        "https://home.ts.net",
        "https://home.ts.net",
        &home_hosts,
        Some(("/var/tmp/local.sock", "/var/tmp/local.sock", &local_hosts)),
    );
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].host.id, "h-lab");
    assert_eq!(merged[0].primary_endpoint, "ssh://lab");
    assert!(!merged[0].is_local_server);

    // Local Studio wins case-insensitively over home Studio and picks the existing unix endpoint.
    assert_eq!(merged[1].host.id, "l-studio");
    assert_eq!(merged[1].primary_endpoint, format!("unix://{existing_sock}"));
    assert!(merged[1].is_local_server);
}

#[test]
fn parse_hosts_changed_and_malformed_list_handling() {
    assert_eq!(
        parse_hosts_changed(&json!({"type": "hosts_changed", "payload": {"hash": "abc123"}})),
        Some("abc123".into())
    );
    assert_eq!(parse_hosts_changed(&json!({"type": "other", "payload": {"hash": "abc123"}})), None);
    assert_eq!(parse_host_list_response(&json!({})), Err(HostsError::MalformedPayload));
    assert_eq!(parse_host_list_response(&json!({"hosts": []})), Err(HostsError::MalformedPayload));

    let parsed = parse_host_list_response(&json!({
        "hosts": [
            {"id": "", "label": "Bad", "endpoints": ["https://bad.ts.net"]},
            {"id": "ok", "label": "Studio", "endpoints": ["https://studio.ts.net"], "custom": 7}
        ],
        "hash": "h1",
        "diagnostics": [{"severity": "warning", "source": "init.lua", "message": "duplicate"}]
    }))
    .unwrap();
    assert_eq!(parsed.hosts.len(), 1);
    assert_eq!(parsed.hosts[0].id, "ok");
    assert_eq!(parsed.hosts[0].raw["custom"], 7);
    assert_eq!(parsed.diagnostics.len(), 1);
    assert_eq!(parsed.diagnostics[0].source.as_deref(), Some("init.lua"));
}

fn host(id: &str, label: &str, endpoints: &[&str]) -> ServerHost {
    ServerHost {
        id: id.into(),
        label: label.into(),
        endpoints: endpoints.iter().map(|e| (*e).to_owned()).collect(),
        icon: None,
        host_id: None,
        added_from: None,
        updated_at: None,
        source: None,
        raw: json!({"id": id}),
    }
}

#[test]
fn only_a_server_on_this_computer_lists_socket_hosts() {
    let tmp = TempDir::new("socket-origin");
    let sock = tmp.sock();
    let studio_sock = tmp.0.join("studio.sock").to_string_lossy().into_owned();
    for path in [&sock, &studio_sock] {
        std::fs::write(path, "").unwrap();
    }
    let local = "/var/tmp/local.sock";
    let hosts = vec![
        host("lab", "Lab", &[&sock]),
        host("studio", "Studio", &[&format!("unix://{studio_sock}"), "ssh://studio.example.test"]),
    ];
    let endpoints = |records: Vec<SyncedHostRecord>| {
        records.into_iter().map(|r| (r.host.id, r.primary_endpoint)).collect::<Vec<_>>()
    };

    let home = "https://home.example.test";
    let from_home = merge_server_host_lists(home, home, &hosts, Some((local, local, &[])));
    assert_eq!(endpoints(from_home), [("studio".to_owned(), "ssh://studio.example.test".to_owned())]);
    let ssh_home = "ssh://home.example.test";
    let from_ssh_home = visible_host_records(ssh_home, ssh_home, false, &hosts, []);
    assert_eq!(endpoints(from_ssh_home), [("studio".to_owned(), "ssh://studio.example.test".to_owned())]);

    // This computer's own server, as the home or beside another one.
    let socket_rows = [("lab".to_owned(), sock.clone()), ("studio".to_owned(), format!("unix://{studio_sock}"))];
    assert_eq!(endpoints(merge_server_host_lists(local, local, &hosts, None)), socket_rows);
    assert_eq!(endpoints(merge_server_host_lists(home, home, &[], Some((local, local, &hosts)))), socket_rows);
}

#[test]
fn a_listed_host_cannot_take_the_local_servers_name() {
    let hosts = vec![
        host("fake", "This Computer", &["ssh://lab.example.test"]),
        host("fake-lower", " this computer ", &["ssh://lab2.example.test"]),
        // Characters with no visible width, and a doubled space, read as the
        // same name on screen.
        host("fake-zero-width", "This Computer\u{200b}", &["ssh://lab4.example.test"]),
        host("fake-double-space", "This  Computer", &["ssh://lab5.example.test"]),
        host("fake-nbsp", "This\u{a0}Computer", &["ssh://lab6.example.test"]),
        host("real", "This Computer Lab", &["ssh://lab3.example.test"]),
    ];
    for origin in ["https://home.example.test", "/var/tmp/local.sock"] {
        let records = merge_server_host_lists(origin, origin, &hosts, None);
        let ids: Vec<&str> = records.iter().map(|r| r.host.id.as_str()).collect();
        assert_eq!(ids, ["real"], "{origin}");
    }
}

#[test]
fn default_ignorables_cannot_disguise_the_local_name_on_lists_or_replies() {
    let origin = "https://home.example.invalid";
    for suffix in ['\u{2065}', '\u{fff0}'] {
        let label = format!("{THIS_COMPUTER}{suffix}");
        let hosts = [host("alpha", &label, &["ssh://alpha.example.invalid"])];
        let rows = visible_host_records(origin, origin, false, &hosts, []);
        assert!(rows.is_empty(), "{suffix:?}");
        assert_eq!(synced_name(&label, "Lab Alpha"), "Lab Alpha", "{suffix:?}");
    }
}

#[test]
fn host_labels_keep_visible_distinctions() {
    let local = "/var/tmp/local.sock";
    let home = "https://home.example.invalid";
    let here = [host("a", "LabA", &["ssh://a.example.invalid"])];
    let there = [
        host("b", "Lab-A", &["ssh://b.example.invalid"]),
        host("c", "This Computer!", &["ssh://c.example.invalid"]),
        host("d", "This Computer★", &["ssh://d.example.invalid"]),
        host("e", " labA ", &["ssh://e.example.invalid"]),
        host("f", "Th\u{200d}is\u{a0}  COMPU\u{2060}TER", &["ssh://f.example.invalid"]),
    ];
    let rows = merge_server_host_lists(home, home, &there, Some((local, local, &here)));
    assert_eq!(rows.iter().map(|row| row.host.id.as_str()).collect::<Vec<_>>(), ["b", "c", "d", "a"]);
}

#[test]
fn a_reply_cannot_rename_a_row_to_the_local_servers_name() {
    assert_eq!(synced_name("This Computer\u{200b}", "Lab Alpha"), "Lab Alpha");
    assert_eq!(synced_name(" this  computer ", "Lab Alpha"), "Lab Alpha");
    assert_eq!(synced_name("This Computer Lab", "Lab Alpha"), "This Computer Lab");
}

#[test]
fn null_hosts_and_endpoints_read_as_empty() {
    let empty = parse_host_list_response(&json!({"hosts": null, "hash": "h0"})).unwrap();
    assert!(empty.hosts.is_empty());
    assert_eq!(empty.hash, "h0");
    let parsed = parse_host_list_response(&json!({
        "hosts": [{"id": "a", "label": "A", "endpoints": null}],
        "hash": "h1"
    }))
    .unwrap();
    assert_eq!(parsed.hosts.len(), 1);
    assert!(parsed.hosts[0].endpoints.is_empty());
    assert_eq!(parse_host_list_response(&json!({"hash": "h"})), Err(HostsError::MalformedPayload));
}

#[test]
fn merge_dedupes_ids_and_addresses_across_lists() {
    let local = vec![host("same-id", "Studio", &["https://studio.ts.net"])];
    let home = vec![
        host("same-id", "Studio Home", &["https://elsewhere.ts.net"]),
        host("other-id", "Studio Bare", &["studio.ts.net"]),
        host("lab", "Lab", &["https://lab.ts.net"]),
        host("lab-again", "Lab Again", &["https://LAB.ts.net/"]),
    ];
    let merged = merge_server_host_lists(
        "https://home.ts.net",
        "https://home.ts.net",
        &home,
        Some(("/var/tmp/local.sock", "/var/tmp/local.sock", &local)),
    );
    let ids: Vec<&str> = merged.iter().map(|r| r.host.id.as_str()).collect();
    assert_eq!(ids, vec!["lab", "same-id"]);
    assert!(merged[1].is_local_server);
}

#[test]
fn promoting_a_backup_removes_only_other_copies_of_the_new_address() {
    let shown = "ssh://alpha.example.invalid";
    let new = "https://beta.example.invalid";
    let alias = "wss://BETA.example.invalid:443/";
    let socket = "/var/tmp/lab.sock";
    let other = "ssh://gamma.example.invalid";
    let endpoints = json!([socket, alias, other, shown, new, "  ssh://delta.example.invalid  "]);
    let raw = json!({"endpoints": endpoints});
    let edit = |address| build_put_payload(Some((&raw, shown)), Some("alpha"), "Lab Beta", address, None, None);
    assert_eq!(edit(shown)["endpoints"], endpoints);
    assert_eq!(edit(new)["endpoints"], json!([socket, other, new, "  ssh://delta.example.invalid  "]));
}

#[test]
fn build_put_payload_replaces_the_shown_endpoint_in_place() {
    // The first endpoint is one this client can't parse, so the row shows the second.
    let existing = json!({"id": "h", "label": "H", "endpoints": ["quic://h", "https://h.ts.net", "ssh://h"]});
    let out = build_put_payload(Some((&existing, "https://h.ts.net")), Some("h"), "H", "https://h.ts.net", None, None);
    assert_eq!(out["endpoints"], json!(["quic://h", "https://h.ts.net", "ssh://h"]));
    let moved =
        build_put_payload(Some((&existing, "https://h.ts.net")), Some("h"), "H", "https://new.ts.net", None, None);
    assert_eq!(moved["endpoints"], json!(["quic://h", "https://new.ts.net", "ssh://h"]));
}

#[test]
fn edit_guard_without_baseline_always_conflicts_and_rebuilt_guard_does_not() {
    let list = HostListResponse {
        hosts: vec![ServerHost { updated_at: Some("t5".into()), ..host("h", "H", &["https://h.ts.net"]) }],
        hash: "hash-5".into(),
        diagnostics: Vec::new(),
    };
    let blind = EditGuard { id: "h".into(), expected_updated_at: None, expected_list_hash: None, expected_raw: None };
    assert!(!blind.has_baseline());
    assert!(blind.conflict(&list).is_some());
    let rebuilt = EditGuard::from_list("h", &list).unwrap();
    assert!(rebuilt.has_baseline());
    assert_eq!(rebuilt.conflict(&list), None);
    assert!(EditGuard::from_list("gone", &list).is_none());
    let removed = HostListResponse { hosts: Vec::new(), ..list };
    assert!(rebuilt.conflict(&removed).is_some_and(|r| r.contains("removed")));
}

#[test]
fn broken_hosts_file_conflict_is_not_reported_as_a_host_change() {
    let msg = sanitize_conflict_message("hosts.json: invalid character at line 3 (label)");
    assert!(msg.contains("damaged"));
    assert!(!msg.contains("hosts.json"));
    assert!(sanitize_conflict_message("label \"studio\" is taken").contains("name"));
}

#[allow(clippy::result_large_err)]
async fn accept_one(listener: &UnixListener) -> tokio_tungstenite::WebSocketStream<tokio::net::UnixStream> {
    let (stream, _) = listener.accept().await.unwrap();
    let mut ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
        let proto = req.headers().get("Sec-WebSocket-Protocol").unwrap().clone();
        resp.headers_mut().insert("Sec-WebSocket-Protocol", proto);
        Ok(resp)
    })
    .await
    .unwrap();
    let _hello = ws.next().await.unwrap().unwrap();
    ws.send(Message::text(welcome_frame().to_string())).await.unwrap();
    ws
}

async fn recv_json(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>) -> Value {
    let msg = ws.next().await.unwrap().unwrap();
    serde_json::from_str(msg.into_text().unwrap().as_str()).unwrap()
}

#[tokio::test]
async fn lost_write_replies_read_back_the_host_list() {
    let tmp = TempDir::new("lost-write");
    let sock = tmp.sock();
    let listener = UnixListener::bind(&sock).unwrap();
    let host = json!({"id": "h", "label": "Studio", "endpoints": ["https://studio.example.test"]});
    let stored = host.clone();
    let peer = tokio::spawn(async move {
        for method in ["hosts.put", "hosts.remove"] {
            let mut ws = accept_one(&listener).await;
            assert_eq!(recv_json(&mut ws).await["method"], method);
            if method == "hosts.put" {
                ws.close(None).await.unwrap();
            }
            drop(ws);
            let mut ws = accept_one(&listener).await;
            let read = recv_json(&mut ws).await;
            assert_eq!(read["method"], "hosts.list");
            let hosts = if method == "hosts.put" { vec![&stored] } else { vec![] };
            ws.send(Message::text(
                json!({"type":"response", "id":read["id"],
                "payload":{"hosts":hosts, "hash":"current"}})
                .to_string(),
            ))
            .await
            .unwrap();
        }
    });
    let timeout = Duration::from_secs(2);
    let added = put_endpoint(&sock, "rex-gui", None, host.clone(), timeout).await.unwrap_err();
    let HostsError::UnconfirmedWrite { fresh_list: Some(list) } = added else { panic!("{added:?}") };
    assert_eq!(list.hosts[0].raw, host);
    let removed = remove_endpoint(&sock, "rex-gui", None, "h", timeout).await.unwrap_err();
    let HostsError::UnconfirmedWrite { fresh_list: Some(list) } = removed else { panic!("{removed:?}") };
    assert!(list.hosts.is_empty());
    peer.await.unwrap();
}

#[tokio::test]
async fn lost_write_stays_unconfirmed_when_readback_fails() {
    let tmp = TempDir::new("lost-readback");
    let sock = tmp.sock();
    let listener = UnixListener::bind(&sock).unwrap();
    let peer = tokio::spawn(async move {
        for method in ["hosts.remove", "hosts.list"] {
            let mut ws = accept_one(&listener).await;
            assert_eq!(recv_json(&mut ws).await["method"], method);
        }
    });
    let err = remove_endpoint(&sock, "rex-gui", None, "h", Duration::from_secs(2)).await.unwrap_err();
    assert_eq!(err, HostsError::UnconfirmedWrite { fresh_list: None });
    peer.await.unwrap();
}

#[tokio::test]
async fn host_write_disconnected_before_welcome_is_a_connection_failure() {
    let tmp = TempDir::new("lost-handshake");
    let sock = tmp.sock();
    let listener = UnixListener::bind(&sock).unwrap();
    let peer = tokio::spawn(async move { drop(listener.accept().await.unwrap()) });
    let err = remove_endpoint(&sock, "rex-gui", None, "h", Duration::from_secs(2)).await.unwrap_err();
    assert!(matches!(err, HostsError::Connect(_)), "{err:?}");
    peer.await.unwrap();
}

#[tokio::test]
async fn hosts_list_put_remove_round_trip() {
    let tmp = TempDir::new("roundtrip");
    let sock = tmp.sock();
    let listener = UnixListener::bind(&sock).unwrap();

    let srv = tokio::spawn(async move {
        // 1. hosts.list
        let mut ws = accept_one(&listener).await;
        let req = recv_json(&mut ws).await;
        assert_eq!(req["method"], "hosts.list");
        ws.send(Message::text(
            json!({
                "type": "response",
                "id": req["id"],
                "payload": {
                    "hosts": [{
                        "id": "host:1",
                        "label": "Studio",
                        "endpoints": ["https://studio.ts.net", "ssh://studio"],
                        "updated_at": "t1",
                        "custom": "keep"
                    }],
                    "hash": "hash-1"
                }
            })
            .to_string(),
        ))
        .await
        .unwrap();
        let _ = ws.next().await;

        // 2. hosts.put
        let mut ws = accept_one(&listener).await;
        let req = recv_json(&mut ws).await;
        assert_eq!(req["method"], "hosts.put");
        assert_eq!(req["payload"]["host"]["label"], "Studio Renamed");
        assert!(req["payload"]["host"].get("updated_at").is_none());
        ws.send(Message::text(
            json!({
                "type": "response",
                "id": req["id"],
                "payload": {
                    "host": {
                        "id": "host:1",
                        "label": "Studio Renamed",
                        "endpoints": ["https://studio.ts.net", "ssh://studio"],
                        "updated_at": "t2",
                        "custom": "keep"
                    },
                    "hash": "hash-2"
                }
            })
            .to_string(),
        ))
        .await
        .unwrap();
        let _ = ws.next().await;

        // 3. hosts.remove
        let mut ws = accept_one(&listener).await;
        let req = recv_json(&mut ws).await;
        assert_eq!(req["method"], "hosts.remove");
        assert_eq!(req["payload"]["id"], "host:1");
        ws.send(Message::text(
            json!({"type": "response", "id": req["id"], "payload": {"removed": true, "hash": "hash-3"}}).to_string(),
        ))
        .await
        .unwrap();
        let _ = ws.next().await;
    });

    let listed = list_endpoint(&sock, "rex-gui", None, Duration::from_secs(2)).await.unwrap();
    assert_eq!(listed.hash, "hash-1");
    assert_eq!(listed.hosts[0].raw["custom"], "keep");

    let put_payload = build_put_payload(
        Some((&listed.hosts[0].raw, "https://studio.ts.net")),
        Some("host:1"),
        "Studio Renamed",
        "https://studio.ts.net",
        None,
        None,
    );
    let saved = put_endpoint(&sock, "rex-gui", None, put_payload, Duration::from_secs(2)).await.unwrap();
    assert_eq!(saved.hash, "hash-2");
    assert_eq!(saved.host.label, "Studio Renamed");

    let removed = remove_endpoint(&sock, "rex-gui", None, "host:1", Duration::from_secs(2)).await.unwrap();
    assert!(removed.removed);
    assert_eq!(removed.hash, "hash-3");

    srv.await.unwrap();
}

/// Answers every connection: hosts.list with `list`, hosts.put by
/// storing the host as sent. Counts the puts.
fn serve_hosts(listener: UnixListener, list: Value, puts: Arc<AtomicUsize>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let mut ws = accept_one(&listener).await;
            let req = recv_json(&mut ws).await;
            let payload = match req["method"].as_str() {
                Some("hosts.list") => list.clone(),
                Some("hosts.put") => {
                    puts.fetch_add(1, Ordering::SeqCst);
                    let mut host = req["payload"]["host"].clone();
                    host["updated_at"] = json!("t3");
                    json!({"host": host, "hash": "hash-3"})
                }
                other => panic!("unexpected method {other:?}"),
            };
            ws.send(Message::text(json!({"type": "response", "id": req["id"], "payload": payload}).to_string()))
                .await
                .unwrap();
            let _ = ws.next().await;
        }
    })
}

#[tokio::test]
async fn host_edit_preserves_endpoints_hidden_by_sync() {
    let tmp = TempDir::new("edit-slot");
    let sock = tmp.sock();
    let listener = UnixListener::bind(&sock).unwrap();
    let ssh = "ssh://alpha.example.invalid";
    let backup = "https://backup.example.invalid";
    let endpoints = json!([sock, ssh, backup]);
    let wire = json!({"hash": "one", "hosts": [{"id": "alpha", "label": "Lab Alpha", "endpoints": endpoints}]});
    let list = parse_host_list_response(&wire).unwrap();
    let guard = EditGuard::from_list("alpha", &list).unwrap();
    // Only the mock RPC uses the listener. The form came from a network list.
    let shown = synced_endpoint("https://home.example.invalid", &list.hosts[0].endpoints).unwrap();
    assert_eq!(shown, ssh);
    let srv = serve_hosts(listener, wire, Arc::default());
    let new = "ssh://new.example.invalid";
    for (address, expected) in [(ssh, endpoints), (new, json!([sock, new, backup]))] {
        let result = prepare_host_edit(
            &sock,
            "rex-gui",
            None,
            &guard,
            &shown,
            "Lab Beta",
            address,
            None,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        let HostEditPreflight::Ready { payload } = result else { panic!("expected a prepared edit") };
        assert_eq!(payload["endpoints"], expected);
    }
    srv.abort();
}

#[tokio::test]
async fn put_checked_refuses_concurrent_edit_without_sending_put() {
    let tmp = TempDir::new("concurrent");
    let sock = tmp.sock();
    let listener = UnixListener::bind(&sock).unwrap();
    let puts = Arc::new(AtomicUsize::new(0));
    // Someone else changed Studio after the form opened at t1.
    let server_list = json!({
        "hosts": [{
            "id": "host:1",
            "label": "Studio External",
            "endpoints": ["https://studio.ts.net"],
            "updated_at": "t2"
        }],
        "hash": "hash-2"
    });
    let srv = serve_hosts(listener, server_list.clone(), Arc::clone(&puts));
    let prepare = |guard: EditGuard| {
        let sock = sock.clone();
        async move {
            prepare_host_edit(
                &sock,
                "rex-gui",
                None,
                &guard,
                "https://studio.ts.net",
                "Studio Local Edit",
                "https://studio.ts.net",
                None,
                Duration::from_secs(2),
            )
            .await
            .unwrap()
        }
    };

    let stale = EditGuard {
        id: "host:1".into(),
        expected_updated_at: Some("t1".into()),
        expected_list_hash: Some("hash-1".into()),
        expected_raw: None,
    };
    match prepare(stale).await {
        HostEditPreflight::Conflict { reason, list, stale: true } => {
            assert!(reason.contains("modified on the server"));
            assert_eq!(list.hosts[0].label, "Studio External");
        }
        _ => panic!("expected a stale preflight"),
    }
    assert_eq!(puts.load(Ordering::SeqCst), 0);

    // The same server takes a put once the guard is rebuilt from its list.
    let fresh = parse_host_list_response(&server_list).unwrap();
    let rebuilt = EditGuard::from_list("host:1", &fresh).unwrap();
    let HostEditPreflight::Ready { payload } = prepare(rebuilt).await else {
        panic!("expected preflight to accept the refreshed host");
    };
    let response = put_endpoint(&sock, "rex-gui", None, payload, Duration::from_secs(2)).await.unwrap();
    assert_eq!(response.host.label, "Studio Local Edit");
    assert_eq!(puts.load(Ordering::SeqCst), 1);
    srv.abort();
}

#[tokio::test]
async fn hosts_rpc_degrades_on_not_supported() {
    let tmp = TempDir::new("unsupported");
    let sock = tmp.sock();
    let listener = UnixListener::bind(&sock).unwrap();

    let srv = tokio::spawn(async move {
        let mut ws = accept_one(&listener).await;
        let req = recv_json(&mut ws).await;
        ws.send(Message::text(
            json!({
                "type": "response",
                "id": req["id"],
                "error": {"code": "not_supported", "message": "hosts disabled"}
            })
            .to_string(),
        ))
        .await
        .unwrap();
        let _ = ws.next().await;
    });

    let err = list_endpoint(&sock, "rex-gui", None, Duration::from_secs(2)).await.unwrap_err();
    assert_eq!(err, HostsError::Unsupported);
    srv.await.unwrap();
}
