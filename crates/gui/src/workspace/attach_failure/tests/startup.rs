use super::*;

#[tokio::test]
async fn fresh_launch_attaches_and_focuses_welcome_first() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let launch = crate::last_session::launch(None, None, None, &endpoint, &Default::default(), false);
    let serve = async {
        let mut peer = accept_test_peer(&listener, false).await;
        bootstrap_reply(
            &mut peer,
            json!([
                {"session_id": "work", "label": "Lab Alpha"},
                {"session_id": "welcome", "label": "Onboarding"}
            ]),
        )
        .await;
        let mut view = json!({"session_id": "welcome", "revision": 1, "active_window_id": "other", "windows": [{
            "window_id": "other", "focused_block_id": "shell", "layers": [{"blocks": [{"block_id": "shell"}]}]
        }, {
            "window_id": "tab", "focused_block_id": "walk", "layers": [{"kind": "tiled", "blocks": [
                {"block_id": "walk", "flavor": crate::onboarding::FLAVOR}
            ]}]
        }]});
        let read = request(&mut peer, "session.view").await;
        assert_eq!(read["payload"]["session_id"], "welcome");
        respond(&mut peer, read, view.clone()).await;
        let attach = request(&mut peer, "session.attach").await;
        assert_eq!(attach["payload"]["session_id"], "welcome");
        respond(&mut peer, attach, json!({"view": view})).await;
        let focus = request(&mut peer, "session.focus_block").await;
        assert_eq!(focus["payload"], json!({"session_id":"welcome", "block_id":"walk"}));
        respond(&mut peer, focus, json!({})).await;
        let read = request(&mut peer, "session.view").await;
        view["active_window_id"] = json!("tab");
        respond(&mut peer, read, view).await;
        peer
    };
    let mut outcome = None;
    let (result, _peer) = tokio::join!(
        attempt(&launch.server, None, Progress::new(RetryTarget::Original(launch.opening)), None, &mut outcome),
        serve
    );
    let opened = result.unwrap().0;
    assert_eq!(opened.session_id, "welcome");
    assert_eq!(opened.view["active_window_id"], "tab");
}

#[tokio::test]
async fn refused_welcome_opens_an_ordinary_session() {
    for add_tab in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let serve = async {
            let mut peer = accept_test_peer(&listener, false).await;
            let rows = if add_tab {
                json!([{"session_id":"work", "label":"Lab Alpha"}, {"session_id":"welcome", "label":"Onboarding"}])
            } else {
                json!([])
            };
            bootstrap_reply(&mut peer, rows.clone()).await;
            if add_tab {
                let read = request(&mut peer, "session.view").await;
                assert_eq!(read["payload"]["session_id"], "welcome");
                respond(&mut peer, read, json!({"session_id":"welcome", "revision":1, "windows":[]})).await;
                let read = request(&mut peer, "session.view").await;
                assert_eq!(read["payload"]["session_id"], "work");
                respond(&mut peer, read, json!({"session_id":"work", "revision":1, "windows":[]})).await;
            } else {
                let list = request(&mut peer, "session.list").await;
                respond(&mut peer, list, json!({"sessions":rows})).await;
            }
            let change = request(&mut peer, if add_tab { "session.new_window" } else { "session.create" }).await;
            refuse(&mut peer, change, "unsupported").await;
            if !add_tab {
                let create = request(&mut peer, "session.create").await;
                assert_eq!(create["payload"]["label"], "main");
                respond(&mut peer, create, json!({"session_id":"work"})).await;
            }
            let attach = request(&mut peer, "session.attach").await;
            assert_eq!(attach["payload"]["session_id"], "work");
            respond(&mut peer, attach, json!({"view":{"session_id":"work"}})).await;
        };
        let mut outcome = None;
        let start =
            attempt(&endpoint, None, Progress::new(RetryTarget::Original(Opening::Welcome)), None, &mut outcome);
        let (result, ()) = tokio::join!(start, serve);
        assert_eq!(result.unwrap().0.session_id, "work");
    }
}

#[tokio::test]
async fn unanswered_welcome_creation_stays_in_recovery() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let mut outcome = None;
    let start = attempt(&endpoint, None, Progress::new(RetryTarget::Original(Opening::Welcome)), None, &mut outcome);
    let serve = async {
        let mut peer = accept_test_peer(&listener, false).await;
        bootstrap_reply(&mut peer, json!([])).await;
        let list = request(&mut peer, "session.list").await;
        respond(&mut peer, list, json!({"sessions":[]})).await;
        request(&mut peer, "session.create").await;
        assert_no_session_request(&mut peer).await;
    };
    let (result, ()) = tokio::join!(control::test_support::with_short_reply_deadlines(start), serve);
    let Err(failure) = result else { panic!("startup must stay in recovery") };
    assert_eq!(failure.retry, RetryTarget::Unconfirmed(Unconfirmed::Create));
}

#[::core::prelude::v1::test]
fn refused_addresses_offer_repair_without_echoing_the_address() {
    use rex_core::server::{AddressRefusal, check_address};
    for (address, reason) in [
        ("https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid:8443", AddressRefusal::Credentials),
        ("https://fixture.invalid?token=SYNTHETIC_QUERY", AddressRefusal::Query),
        ("https://fixture.invalid#redirect=fixture@SYNTHETIC_FRAG", AddressRefusal::Fragment),
        ("https://fixture.invalid%3Ftoken%3DSYNTHETIC_QUERY", AddressRefusal::PercentEncoding),
        ("ssh://operator@fixture.invalid?token=SYNTHETIC_QUERY", AddressRefusal::Query),
        ("ssh://fixture.invalid#token=SYNTHETIC_FRAG", AddressRefusal::Fragment),
    ] {
        let failure = StartupFailure::classify(&check_address(address).unwrap_err(), Phase::BadAddress, original());
        let ui = failure.presentation("SYNTHETIC_HOST", address, false);
        assert_eq!(ui.title, "Invalid server address.");
        assert!(ui.detail.starts_with(reason.message()));
        assert!(!ui.tooltip().contains("SYNTHETIC"));
        assert_eq!(ui.actions, [Action::EditHost, Action::ChangeHost]);
        let name = crate::settings::Settings::default().host_name(address).unwrap();
        assert!(!name.to_ascii_lowercase().contains("synthetic"), "window title would echo the address: {name}");
    }
}

#[::core::prelude::v1::test]
fn no_server_over_ssh_names_the_host_and_how_to_start_one() {
    let target = rex_core::ssh::SshTarget::parse("fixture@build-01.example.invalid").unwrap();
    let reset = io::Error::from(io::ErrorKind::ConnectionReset);
    let err = rex_core::ssh::no_server(&target, reset.into()).context("private URL");
    let failure = StartupFailure::classify(&err, Phase::Connect, original());
    let ui = failure.presentation("Build 01", "ssh://fixture@build-01.example.invalid", false);
    assert_eq!(ui.title, "Could not connect to Build 01.");
    assert!(
        ui.detail.starts_with("No Rex server answered at its default socket on build-01.example.invalid."),
        "{}",
        ui.detail
    );
    assert!(!ui.tooltip().contains("private"));
    assert_eq!(ui.actions, [Action::Retry, Action::EditHost, Action::ChangeHost]);
}

#[::core::prelude::v1::test]
fn classifies_startup_failures_and_supplies_the_same_safe_text_to_the_tooltip() {
    use Action::*;
    let generic = [
        (io::ErrorKind::ConnectionRefused, "The connection was refused."),
        (io::ErrorKind::TimedOut, "The request timed out."),
    ];
    let change = [Retry, EditHost, ChangeHost];
    let title = "Could not connect to Lab.";
    let fix = "If you change the address, select the corrected host with Switch Host.";
    let generic_detail = Phase::Connect.detail();
    let tls = io::Error::new(
        io::ErrorKind::InvalidData,
        rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
    );
    let certificate = StartupFailure::classify(&tls.into(), Phase::Connect, original());
    let cert_detail = format!(
        "The app could not verify the certificate for lab.invalid:8443.\n\n{}\n\n{fix}",
        CertificateProblem::UnknownIssuer.detail()
    );
    let mut rows = vec![
        (
            StartupFailure::classify(&ssh(SshProblem::UnknownHostKey), Phase::Connect, original()),
            "SSH host key not trusted.",
            "Check the fingerprint with the host administrator before trusting the key. Then come back here and retry."
                .to_owned(),
            "Host key not trusted",
            vec![ReviewHostKey, Retry],
        ),
        (
            StartupFailure::classify(&ssh(SshProblem::ChangedHostKey), Phase::Connect, original()),
            title,
            format!(
                "The SSH host key has changed. SSH refuses the connection until you verify why the key changed and correct known_hosts.\n\n{fix}"
            ),
            "Could not connect",
            change.to_vec(),
        ),
        (
            StartupFailure::classify(
                &ssh(rex_core::ssh::classify("WARNING: REVOKED HOST KEY DETECTED!")),
                Phase::Connect,
                original(),
            ),
            title,
            format!(
                "The SSH host key has been revoked. Contact the host administrator before connecting again.\n\n{fix}"
            ),
            "Could not connect",
            change.to_vec(),
        ),
        (certificate, "Certificate not trusted.", cert_detail, "TLS error", vec![Retry, EditHost]),
        (
            StartupFailure::classify(&anyhow::anyhow!("private frame"), Phase::Connect, original()),
            title,
            format!("{generic_detail}\n\n{fix}"),
            "Could not connect",
            change.to_vec(),
        ),
    ];
    for hi in [9, 19] {
        rows.push((
            StartupFailure { kind: Kind::TooOld(0, hi), detail: String::new(), retry: original() },
            "Rex on Lab is too old for this app.",
            format!("It offers API r0–r{hi}; this app needs r20 or later. Update Rex on Lab."),
            "Server too old",
            vec![Retry],
        ));
    }
    for (kind, reason) in generic {
        let err = anyhow::Error::new(io::Error::from(kind)).context("private address");
        rows.push((
            StartupFailure::classify(&err, Phase::Connect, original()),
            title,
            format!("{generic_detail} {reason}\n\n{fix}"),
            "Could not connect",
            change.to_vec(),
        ));
    }
    for (failure, title, detail, chip, actions) in rows {
        let ui = failure.presentation(
            "Lab",
            "https://private-user:private-password@lab.invalid:8443/?token=private-query",
            false,
        );
        assert_eq!(ui.title, title);
        assert_eq!(ui.detail, detail);
        assert_eq!(ui.tooltip(), format!("{title}\n{detail}"));
        assert_eq!(ui.chip, chip);
        assert_eq!(ui.actions, actions);
    }
    assert!(
        !StartupFailure::classify(&anyhow::anyhow!("failed"), Phase::Connect, original())
            .presentation("This Computer", "/private/socket", true)
            .can_edit
    );
}

#[tokio::test]
async fn a_missing_local_socket_says_how_to_start_a_server() {
    let dir = crate::test_socket::socket_dir(&["server.sock"]);
    let socket = dir.path().join("server.sock");
    let endpoint = socket.to_str().unwrap();
    let error =
        rex_core::control::Control::connect_as(endpoint, "fixture").await.err().expect("no server is listening");
    let ui = StartupFailure::classify(&error, Phase::Connect, original()).presentation("This Computer", endpoint, true);
    assert_eq!(
        ui.detail,
        "Could not establish a connection to the Rex server. The server socket does not exist.\n\n\
         If Rex is not running on this computer, start it with rex server start, then choose Retry."
    );
    // Only the direct Unix connect says nothing is listening. A reset on an open socket does not.
    let reset = anyhow::Error::new(io::Error::from(io::ErrorKind::ConnectionReset)).context("after connect");
    let ui = StartupFailure::classify(&reset, Phase::Connect, original()).presentation("This Computer", endpoint, true);
    assert!(!ui.detail.contains("rex server start"));
}

#[::core::prelude::v1::test]
fn only_startup_failure_shows_the_panel_and_retry_is_claimed_once() {
    with_test_workspace(
        module_path!(),
        "only_startup_failure_shows_the_panel_and_retry_is_claimed_once",
        |workspace, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
            let error = anyhow::anyhow!("private frame containing a reconnect token");
            let failure = StartupFailure::classify(&error, Phase::Connect, original());
            for (endpoint, host) in [
                (
                    "https://private-user:private-password@lab.invalid:8443/?token=private-query@leaked",
                    "lab.invalid:8443",
                ),
                ("lab.invalid?redirect=https://private-query-value", "lab.invalid"),
                ("lab.invalid:bad?redirect=https://private-query-value", "Current Server"),
                ("https://[::1]private", "Current Server"),
                ("unknown://private-host", "Current Server"),
                ("ssh://a@b@private-host", "Current Server"),
            ] {
                startup_fixture_at(cx, rt.handle(), endpoint)
                    .update(cx, |ws, window, _| {
                        assert!(ws.startup_failure().is_none());
                        ws.on_initial_failure(failure.clone());
                        let ui = ws.startup_failure().unwrap();
                        assert_eq!(ui.title, format!("Could not connect to {host}."), "{endpoint}");
                        assert!(!ui.tooltip().contains("private") && !ui.tooltip().contains("leaked"), "{endpoint}");
                        window.remove_window();
                    })
                    .unwrap();
            }
            let _peer = workspace
                .update(cx, |ws, window, cx| {
                    let peer = install_test_terminal_peer(ws);
                    for step in [Link::Up, Link::Lost("fixture".into()), Link::Failed("fixture".into())] {
                        match &step {
                            Link::Lost(_) => ws.observe_test_host_lost(window, cx),
                            Link::Failed(_) => ws.observe_test_host_gone(window, cx),
                            _ => {}
                        }
                        ws.on_initial_failure(failure.clone());
                        assert_eq!(ws.status(), &step);
                        assert!(ws.startup_failure().is_none());
                    }
                    peer
                })
                .unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            startup_fixture_at(cx, rt.handle(), &endpoint)
                .update(cx, |ws, window, cx| {
                    ws.on_initial_failure(failure);
                    ws.startup_failure_action(Action::Retry, window, cx);
                    ws.startup_failure_action(Action::Retry, window, cx);
                    assert!(matches!(ws.status(), Link::Connecting));
                })
                .unwrap();
            rt.block_on(async {
                let mut peer = accept_test_peer(&listener, false).await;
                request(&mut peer, "session.bootstrap").await;
                assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err());
            });
        },
    );
}

#[::core::prelude::v1::test]
fn blank_add_host_name_does_not_save_a_refused_address() {
    use crate::{
        home_sync::{HomeSyncState, HomeSyncStatus},
        settings_window::{self, Section, model::Page},
        tailnet::{TEST_LIST, TailnetList, TailnetUnavailable},
    };

    with_test_clipboard_workspace(module_path!(), "blank_add_host_name_does_not_save_a_refused_address", |w, app| {
        TEST_LIST.set(Some(TailnetList::Unavailable(TailnetUnavailable::NoPeers)));
        let local = format!("{}/missing.sock", std::env::var("HOME").unwrap());
        let settings = app.update(|cx| {
            settings_window::open_linked_window(
                Page::Section(Section::RemoteHosts),
                false,
                Default::default(),
                Some(local.clone()),
                local.clone(),
                HomeSyncState { status: HomeSyncStatus::Unsupported, ..Default::default() },
                crate::diagnostics::local(&local, false, false),
                Box::new(|_, _| {}),
                cx,
            )
            .unwrap()
        });
        let endpoint = "https://fixture.invalid#redirect=fixture@SYNTHETIC_FRAG";
        app.update(|cx| {
            settings
                .update(cx, |sw, window, cx| {
                    sw.open_startup_host(None, endpoint, false, window, cx).unwrap();
                    sw.save_host(None, window, cx);
                    assert_eq!(sw.host_error.as_deref(), Some(rex_core::server::AddressRefusal::Fragment.message()));
                })
                .unwrap();
        });
        app.run_until_parked();
        app.update(|cx| {
            assert!(w.read(cx).unwrap().settings.remote_hosts.iter().all(|row| row.address != endpoint));
        });
    });
}

#[::core::prelude::v1::test]
fn change_host_does_not_offer_a_refused_address() {
    use crate::{
        host_picker::{self, HostVerb},
        settings::RemoteHost,
    };
    use rex_core::server::check_address;

    with_test_workspace(module_path!(), "change_host_does_not_offer_a_refused_address", |workspace, cx| {
        let endpoint = "https://fixture.invalid:8443#SYNTHETIC_FRAG";
        let label = "https://fixture.invalid:8443";
        workspace
            .update(cx, |ws, window, cx| {
                ws.settings.remote_hosts.push(RemoteHost {
                    id: "legacy".into(),
                    name: "SYNTHETIC_FRAG".into(),
                    address: endpoint.into(),
                    icon: Default::default(),
                    paused: false,
                    home_key: None,
                    allow_script_questions: false,
                    script_questions_identity: None,
                });
                let error = check_address(endpoint).unwrap_err();
                ws.on_initial_failure(StartupFailure::classify(&error, Phase::BadAddress, original()));
                ws.startup_failure_action(Action::ChangeHost, window, cx);
                let rows = host_picker::rows(HostVerb::Switch, &ws.listed_hosts(), &|_| None);
                assert!(!rows.iter().any(|row| row.title == label || row.title.contains("SYNTHETIC")));
                ws.command_in(Command::Host(HostVerb::Switch, Some(endpoint.into())), window, cx);
                assert!(ws.switches.host.is_none());
                assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), format!("No host named “{label}”"));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn stage_paints_the_startup_failure_card_only_for_first_attach() {
    with_test_clipboard_workspace(
        module_path!(),
        "stage_paints_the_startup_failure_card_only_for_first_attach",
        |workspace, app| {
            let raised = app.update(|cx| workspace.read(cx).unwrap().interface_theme().raised);
            let paints_card = |cx: &mut gpui_kit::App| {
                cx.update_window(workspace.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.painted_quads().iter().any(|q| {
                        q.background == crate::theme::color(raised).into()
                            && q.corner_radii.top_left.as_f32() == 12.0 * window.scale_factor()
                    })
                })
                .unwrap()
            };
            assert!(!app.update(paints_card));
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        ws.on_initial_failure(StartupFailure::classify(
                            &io::Error::from(io::ErrorKind::ConnectionRefused).into(),
                            Phase::Connect,
                            original(),
                        ));
                        cx.notify();
                    })
                    .unwrap()
            });
            assert!(app.update(paints_card), "the stage should paint the recovery card");
            app.update(|cx| workspace.update(cx, |ws, window, cx| ws.observe_test_host_lost(window, cx)).unwrap());
            assert!(!app.update(paints_card));
        },
    );
}

#[::core::prelude::v1::test]
fn unanswered_or_unidentified_create_cannot_be_retried() {
    for err in [
        anyhow::Error::new(Unanswered { waited: Duration::from_secs(1) }),
        session::create::MalformedCreateReply::for_operation::<session::create::CreateSession>().into(),
    ] {
        let mut target = RetryTarget::Original(Opening::NewSession(Box::default()));
        let err = target.created(Err(err)).unwrap_err();
        let failure = StartupFailure::classify(&err, Phase::Create, target);
        let ui = failure.presentation("Lab", "https://lab.invalid", false);
        assert_eq!(failure.retry, RetryTarget::Unconfirmed(Unconfirmed::Create));
        assert_eq!(ui.actions, [Action::ChangeHost, Action::EditHost]);
        assert_eq!(ui.title, "Lab did not confirm the new session.");
        assert_eq!(ui.chip, "Not confirmed");
        assert_eq!(
            ui.detail,
            "It may have been created. Use Change Host to choose where to open a session instead of repeating the request."
        );
        assert!(failure.retry.initial_session(&[]).is_err());
    }
}

#[::core::prelude::v1::test]
fn transferred_tab_keeps_its_exact_target_and_warning_on_retry() {
    let target = RetryTarget::Original(Opening::Transferred {
        id: "destination".into(),
        tab: "tab".into(),
        name: "Destination".into(),
    });
    let failure = StartupFailure::classify(&anyhow::anyhow!("failed"), Phase::Attach, target.clone());
    assert_eq!(failure.retry, target);
    assert_eq!(
        failure.retry.initial_session(&[]).unwrap(),
        InitialSession::Transfer { id: "destination", tab: "tab", name: "Destination" }
    );
    assert!(failure.presentation("This Computer", "/private/socket", true).detail.contains("The tab moved"));
}

#[::core::prelude::v1::test]
fn suspension_freezes_the_retry_target_before_or_after_a_mutation() {
    let fresh = RetryTarget::Original(Opening::NewSession(Box::default()));
    let mut before = PendingAttach::new(fresh.clone());
    before.suspend();
    assert!(before.progress.begin(Unconfirmed::Create).is_err());
    assert_eq!(before.target(), Some(fresh.clone()));

    let mut queued = PendingAttach::new(fresh.clone());
    assert_eq!(queued.progress.begin(Unconfirmed::Create).unwrap(), fresh);
    queued.suspend();
    let exact = RetryTarget::ExactSession("created".into());
    queued.progress.settled(exact.clone());
    assert_eq!(queued.target(), Some(RetryTarget::Unconfirmed(Unconfirmed::Create)));

    let mut answered = PendingAttach::new(fresh);
    answered.progress.begin(Unconfirmed::Create).unwrap();
    answered.progress.settled(exact.clone());
    answered.suspend();
    assert_eq!(answered.target(), Some(exact));

    let mut moved = PendingAttach::new(RetryTarget::Original(Opening::Transferred {
        id: "dest".into(),
        tab: "tab".into(),
        name: "Destination".into(),
    }));
    moved.progress.begin(Unconfirmed::Transfer).unwrap();
    moved.suspend();
    assert!(moved.transferred);
    let failure =
        StartupFailure::classify(&Unanswered { waited: Duration::ZERO }.into(), Phase::Attach, moved.target().unwrap());
    let ui = failure.presentation("Lab", "https://lab.invalid", false);
    assert!(ui.detail.contains("tab moved"));
    assert!(!ui.actions.contains(&Action::Retry));
}

fn ssh(problem: SshProblem) -> anyhow::Error {
    anyhow::Error::new(SshError { host: "private argument".into(), problem }).context("private URL")
}
