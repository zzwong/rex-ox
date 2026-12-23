use super::*;

#[::core::prelude::v1::test]
fn named_launch_uses_the_same_id_with_or_without_the_resolver() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        const ID: &str = "session:literal";
        for unavailable in [None, Some("method_not_found"), Some("revision_too_low")] {
            for reverse in [false, true] {
                let mut rows = [
                    json!({"session_id":"session:suffix-work", "label":"other"}),
                    json!({"session_id":ID, "label":"work"}),
                ];
                if reverse {
                    rows.reverse();
                }
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let server = async {
                    let mut peer = accept_test_peer(&listener, false).await;
                    bootstrap_reply(&mut peer, json!(rows)).await;
                    let req = resolver_request(&mut peer, ID).await;
                    match unavailable {
                        Some(code) => refuse(&mut peer, req, code).await,
                        None => respond(&mut peer, req, resolution(ID)).await,
                    }
                    let req = request(&mut peer, "session.attach").await;
                    assert_eq!(req["payload"]["session_id"], ID);
                    respond(&mut peer, req, json!({"view":{}})).await;
                    assert_no_session_request(&mut peer).await;
                };
                let client = async {
                    let (attachment, _) = attempt(&endpoint, None, named("work"), None, &mut None).await.unwrap();
                    assert_eq!(attachment.session_id, ID);
                    attachment.ctl.close();
                };
                tokio::join!(server, client);
            }
        }
    });
}

#[::core::prelude::v1::test]
fn unmatched_or_non_session_queries_do_not_attach_or_create() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        for query in ["", "  ", "block:01a22d39-9a41-7496-b3b5-3ca7c44c6cf9", "wrong"] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = async {
                let mut peer = accept_test_peer(&listener, false).await;
                bootstrap_reply(&mut peer, json!([{"session_id":"session:only", "label":"work"}])).await;
                assert_no_session_request(&mut peer).await;
            };
            let client = async {
                let Err(failure) = attempt(&endpoint, None, named(query), None, &mut None).await else {
                    panic!("opened {query:?}")
                };
                assert_eq!(failure.kind, Kind::NamedSession);
                assert!(failure.detail.contains("was not found"));
            };
            tokio::join!(server, client);
        }
    });
}

#[::core::prelude::v1::test]
fn incomplete_bootstrap_cannot_make_a_duplicate_name_look_unique() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        for malformed in [json!({"label":"work"}), json!({"session_id":"", "label":"work"})] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = async {
                let mut peer = accept_test_peer(&listener, false).await;
                bootstrap_reply(&mut peer, json!([{"session_id":"session:only", "label":"work"}, malformed])).await;
                assert_no_session_request(&mut peer).await;
            };
            let client = async {
                let Err(failure) = attempt(&endpoint, None, named("work"), None, &mut None).await else {
                    panic!("opened")
                };
                let ui = failure.presentation("Lab", &endpoint, false);
                assert_eq!(failure.kind, Kind::NamedSession);
                assert_eq!(ui.detail, Phase::Resolve.detail());
                assert!(ui.actions.contains(&Action::Retry));
            };
            tokio::join!(server, client);
        }
    });
}

#[::core::prelude::v1::test]
fn malformed_or_ambiguous_resolver_replies_do_not_fall_back() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        const ID: &str = "session:original";
        let mut other = resolution(ID);
        other["results"][0]["target"]["session_id"] = json!("session:elsewhere");
        let mut block = resolution(ID);
        block["results"][0]["target"]["kind"] = json!("block");
        for reply in [
            json!({}),
            resolution("wrong query"),
            other,
            block,
            json!({"results":[{"query":ID, "status":"ambiguous", "reason":"private server description"}]}),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let detail = if reply["results"][0]["status"] == "ambiguous" {
                NamedSessionError::Ambiguous.to_string()
            } else {
                Phase::Resolve.detail().to_owned()
            };
            let server = async {
                let mut peer = accept_test_peer(&listener, false).await;
                bootstrap_reply(&mut peer, json!([{"session_id":ID, "label":"work"}])).await;
                let req = resolver_request(&mut peer, ID).await;
                respond(&mut peer, req, reply).await;
                assert_no_session_request(&mut peer).await;
            };
            let client = async {
                let Err(failure) = attempt(&endpoint, None, named("work"), None, &mut None).await else {
                    panic!("opened")
                };
                assert_eq!(failure.detail, detail);
                assert!(failure.detail.len() < 200);
                assert!(!failure.detail.contains("private"));
            };
            tokio::join!(server, client);
        }
    });
}

#[::core::prelude::v1::test]
fn a_late_resolver_reply_never_opens_the_named_session() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        const ID: &str = "session:original";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let expired = tokio::sync::Notify::new();
        let server = async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":ID, "label":"work"}])).await;
            let req = resolver_request(&mut peer, ID).await;
            tokio::time::timeout(Duration::from_secs(3), expired.notified()).await.unwrap();
            let late = json!({"type":"response", "id":req["id"], "seq":0, "payload":resolution(ID)});
            let _ = peer.send(Message::text(late.to_string())).await;
            assert_no_session_request(&mut peer).await;
        };
        let client = async {
            let mut attach_outcome = None;
            let attempt = attempt(&endpoint, None, named("work"), None, &mut attach_outcome);
            let Err(failure) = control::test_support::with_short_reply_deadlines(attempt).await else {
                panic!("opened")
            };
            assert_eq!(attach_outcome, None);
            assert_eq!(failure.retry, RetryTarget::NamedSession(ID.into()));
            let ui = failure.presentation("Lab", &endpoint, false);
            assert_eq!(ui.detail, "The session lookup timed out. No session was opened. Retry to check again.");
            assert!(ui.actions.contains(&Action::Retry));
            expired.notify_one();
        };
        tokio::join!(server, client);
    });
}

#[::core::prelude::v1::test]
fn a_confirmed_id_that_vanishes_cannot_be_replaced_on_retry() {
    assert_vanished_id_stays_missing(false);
}

#[::core::prelude::v1::test]
fn retry_does_not_attach_a_missing_id_without_the_resolver() {
    assert_vanished_id_stays_missing(true);
}

#[::core::prelude::v1::test]
fn unanswered_named_attach_is_retried_once_on_a_fresh_client() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        const ID: &str = "session:original";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = async {
            let mut first = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut first, json!([{"session_id":ID, "label":"work"}])).await;
            let req = resolver_request(&mut first, ID).await;
            respond(&mut first, req, resolution(ID)).await;
            let req = request(&mut first, "session.attach").await;
            assert_eq!(req["payload"]["session_id"], ID);
            // Keep the production deadline, but move the clock only after the attach is on the wire.
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(15)).await;
            tokio::time::resume();
            // The first attach gets no reply. Any further request on this socket fails the test.
            tokio::time::timeout(Duration::from_secs(3), async {
                let next = first.next().await;
                assert!(matches!(next, None | Some(Ok(Message::Close(_)))), "unexpected request: {next:?}");
            })
            .await
            .unwrap();

            let mut retry = accept_test_peer(&listener, false).await;
            bootstrap_reply(
                &mut retry,
                json!([
                    {"session_id":"session:new", "label":"work"},
                    {"session_id":ID, "label":"renamed"},
                ]),
            )
            .await;
            let req = resolver_request(&mut retry, ID).await;
            respond(&mut retry, req, resolution(ID)).await;
            let req = request(&mut retry, "session.attach").await;
            assert_eq!(req["payload"]["session_id"], ID);
            respond(&mut retry, req, json!({"view":{}})).await;
            assert_no_session_request(&mut retry).await;
        };
        let client = async {
            let mut attach_outcome = None;
            let Err(failure) = attempt(&endpoint, None, named("work"), None, &mut attach_outcome).await else {
                panic!("opened")
            };
            assert_eq!(attach_outcome, Some(AttachOutcome::Deadline));
            assert_eq!(failure.retry, RetryTarget::NamedSession(ID.into()));
            let ui = failure.presentation("Lab", &endpoint, false);
            assert!(ui.detail.contains("did not reply within 15s"));
            assert!(ui.actions.contains(&Action::Retry));
            let (attached, _) =
                attempt(&endpoint, None, Progress::new(failure.retry), None, &mut attach_outcome).await.unwrap();
            assert_eq!(attach_outcome, Some(AttachOutcome::Replied));
            assert_eq!(attached.session_id, ID);
            attached.ctl.close();
        };
        tokio::join!(server, client);
    });
}

fn resolution(id: &str) -> Value {
    json!({"results":[{"query":id, "status":"resolved", "target":{
        "kind":"session", "session_id":id, "label":"work"
    }}]})
}

fn assert_vanished_id_stays_missing(resolver_unavailable: bool) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        const ID: &str = "session:original";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":ID, "label":"work"}])).await;
            let req = resolver_request(&mut peer, ID).await;
            respond(&mut peer, req, resolution(ID)).await;
            let req = request(&mut peer, "session.attach").await;
            assert_eq!(req["payload"]["session_id"], ID);
            refuse(&mut peer, req, "not_found").await;
            assert_no_session_request(&mut peer).await;
            let mut retry = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut retry, json!([{"session_id":"session:new", "label":"work"}])).await;
            let req = resolver_request(&mut retry, ID).await;
            if resolver_unavailable {
                refuse(&mut retry, req, "method_not_found").await;
            } else {
                respond(&mut retry, req, json!({"results":[{"query":ID, "status":"not_found"}]})).await;
            }
            assert_no_session_request(&mut retry).await;
        };
        let client = async {
            let Err(first) = attempt(&endpoint, None, named("work"), None, &mut None).await else { panic!("opened") };
            assert_eq!(first.retry, RetryTarget::NamedSession(ID.into()));
            assert!(first.detail.contains("was not found"));
            let Err(retry) = attempt(&endpoint, None, Progress::new(first.retry), None, &mut None).await else {
                panic!("retried into another session")
            };
            assert_eq!(retry.retry, RetryTarget::NamedSession(ID.into()));
            assert_eq!(retry.detail, first.detail);
        };
        tokio::join!(server, client);
    });
}
