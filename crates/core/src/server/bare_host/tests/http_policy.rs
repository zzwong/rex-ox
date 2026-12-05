use super::*;

#[tokio::test]
async fn fake_dials_check_both_socket_addresses_before_http_upgrade() {
    for (peer, local, allowed) in [
        ("127.0.0.1", "127.0.0.2", true),
        ("[::1]", "[::1]", true),
        ("[::ffff:127.0.0.1]", "127.0.0.2", true),
        ("127.0.0.1", "100.64.0.2", false),
        ("127.0.0.1", "192.168.1.5", false),
        ("100.64.0.1", "127.0.0.1", false),
        ("100.64.0.1", "192.168.1.5", false),
        ("100.64.0.1", "100.128.0.1", false),
        ("100.64.0.1", "100.127.255.254", true),
        ("100.127.255.254", "100.64.0.1", true),
        ("100.128.0.1", "100.64.0.1", false),
        ("10.0.0.1", "100.64.0.1", false),
        ("192.168.1.5", "100.64.0.1", false),
        ("203.0.113.1", "100.64.0.1", false),
        ("[::ffff:203.0.113.1]", "100.64.0.1", false),
        ("[::ffff:100.64.0.1]", "[::ffff:100.64.0.2]", true),
        ("[fd7a:115c:a1e0::1]", "[fd7a:115c:a1e0::2]", true),
        ("[fd7a:115c:a1e1::1]", "[fd7a:115c:a1e0::2]", false),
        ("[fd7a:115c:a1e0::1]", "[fd7a:115c:a1e1::2]", false),
        ("[fd7a:115c:a1e0:b1a::1]", "[fd7a:115c:a1e0::2]", false),
        ("[fd7a:115c:a1e0::1]", "[fd7a:115c:a1e0:b1a::2]", false),
        ("[fd7a:115c:a1e0:b1b::1]", "[fd7a:115c:a1e0::2]", true),
    ] {
        let peer = format!("{peer}:7297").parse().unwrap();
        let mut upgraded = false;
        let result = try_candidates("fixture.test".into(), Instant::now() + CONNECT_TIMEOUT, |candidate| {
            std::future::ready(if candidate.tls {
                Err(refusal(404))
            } else {
                authorize_http(candidate, || Ok(peer), || Ok(format!("{local}:50000").parse().unwrap()))
                    .inspect(|_| upgraded = true)
            })
        })
        .await;
        assert_eq!(upgraded, allowed, "peer {peer}, local {local}");
        if allowed {
            assert_eq!(result.unwrap(), (CANDIDATES[2], Some(peer)));
        } else {
            assert!(result.unwrap_err().to_string().contains(HTTP_NOT_ALLOWED));
        }
    }
    let missing = || Err(io::ErrorKind::NotConnected.into());
    assert!(authorize_http(CANDIDATES[2], missing, || panic!("no peer")).is_err());
    assert!(authorize_http(CANDIDATES[2], || Ok("127.0.0.1:7297".parse().unwrap()), missing).is_err());
    assert_eq!(authorize_http(CANDIDATES[0], missing, missing).unwrap(), None);
}

#[tokio::test]
async fn subsequent_http_dials_use_the_original_peer_without_resolving_the_name() {
    let resolution = Resolution::default();
    let host = "fixture.test";
    let peer = "127.0.0.2:41234".parse().unwrap();
    let other = "127.0.0.3:41234".parse().unwrap();
    let mut dials = Vec::new();
    for i in 0..3 {
        let (reached, _) = open_with(&resolution, host, |choice, probe| {
            let destination = choice.destination(host);
            dials.push((destination, probe));
            std::future::ready(match destination {
                Destination::Named(_, candidate) if candidate.tls => Err(refusal(404)),
                Destination::Named(_, _) => {
                    let resolved = if i == 0 { peer } else { other };
                    Ok((resolved, Some(resolved)))
                }
                Destination::Pinned(addr) => Ok((addr, Some(addr))),
            })
        })
        .await
        .unwrap();
        assert_eq!(reached, peer);
    }
    assert_eq!(
        dials,
        [
            (Destination::Named(host, CANDIDATES[0]), true),
            (Destination::Named(host, CANDIDATES[1]), true),
            (Destination::Named(host, CANDIDATES[2]), true),
            (Destination::Pinned(peer), false),
            (Destination::Pinned(peer), false),
        ]
    );
}

#[test]
fn bare_host_failure_labels_the_saved_host() {
    let target = Target::parse("Build.Example.Test").unwrap();
    assert_eq!(label("Build.Example.Test", &target), "Build.Example.Test");
    let bad = Target::parse("[SYNTHETIC_HOST+]").unwrap();
    assert_eq!(label("SYNTHETIC_HOST+", &bad), "the server");
    assert_eq!(target.label(), "https://build.example.test");
}
