use std::{io, time::Duration};

use futures::{SinkExt, StreamExt};
use gpui_kit::{App, AppContext, WindowHandle, WindowOptions};
use rex_core::control::{CertificateProblem, Unanswered};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use super::{
    super::tests::{
        accept_test_peer, install_test_terminal_peer, test_workspace_root_at, with_test_clipboard_workspace,
        with_test_workspace,
    },
    *,
};

async fn attempt(
    server: &str,
    label: Option<&str>,
    progress: Progress,
    argv: Option<&[String]>,
    attach_outcome: &mut Option<AttachOutcome>,
) -> Result<(Attachment, Option<StartupNotice>), Box<StartupFailure>> {
    attempt_with_shell(
        server,
        label,
        progress,
        WorkspaceRole::Normal,
        StartupShell { argv, folder: None },
        attach_outcome,
    )
    .await
}

impl StartupFailure {
    fn presentation(&self, host: &str, endpoint: &str, is_local: bool) -> Presentation {
        self.presentation_for(host, endpoint, is_local, WorkspaceRole::Normal)
    }
}

fn original() -> RetryTarget {
    RetryTarget::Original(Opening::Pick(None))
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

fn startup_fixture_at(cx: &mut App, rt: &tokio::runtime::Handle, endpoint: &str) -> WindowHandle<Workspace> {
    cx.open_window_sync(WindowOptions::default(), |window, cx| {
        cx.new(|cx| {
            let mut ws = test_workspace_root_at(rt, endpoint, window, cx);
            ws.local_server = "activity-test".into();
            ws
        })
    })
    .unwrap()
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

fn ssh(problem: SshProblem) -> anyhow::Error {
    anyhow::Error::new(SshError { host: "private argument".into(), problem }).context("private URL")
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

async fn request(peer: &mut super::super::tests::TestPeer, method: &str) -> Value {
    let message = tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap().unwrap().unwrap();
    let request: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
    assert_eq!(request["method"], method);
    request
}

#[::core::prelude::v1::test]
fn ambiguous_launch_targets_refuse_before_any_session_request() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        for (query, mut rows) in [
            (
                "work",
                [
                    json!({"session_id":"session:a111", "label":"work"}),
                    json!({"session_id":"session:b222", "label":"work"}),
                ],
            ),
            (
                "1234",
                [
                    json!({"session_id":"session:a1234", "label":"work"}),
                    json!({"session_id":"session:b1234", "label":"logs"}),
                ],
            ),
        ] {
            for _ in 0..2 {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let server = async {
                    let mut peer = accept_test_peer(&listener, false).await;
                    bootstrap_reply(&mut peer, json!(rows)).await;
                    assert_no_session_request(&mut peer).await;
                };
                let client = async {
                    let Err(failure) = attempt(&endpoint, None, named(query), None, &mut None).await else {
                        panic!("opened an ambiguous target")
                    };
                    let ui = failure.presentation("Lab", &endpoint, false);
                    assert!(ui.detail.contains("full session ID"));
                    assert!(ui.detail.len() < 200);
                };
                tokio::join!(server, client);
                rows.reverse();
            }
        }
    });
}

async fn assert_no_session_request(peer: &mut super::super::tests::TestPeer) {
    let next = tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap();
    assert!(matches!(next, None | Some(Ok(Message::Close(_)))), "unexpected request: {next:?}");
}

fn open_saved_restart(ws: &mut Workspace, window: &mut Window, cx: &mut gpui_kit::Context<Workspace>) {
    open_saved_target(ws, window, cx, false);
}

fn open_saved_target(ws: &mut Workspace, window: &mut Window, cx: &mut gpui_kit::Context<Workspace>, quiet: bool) {
    use crate::{
        settings::{HostIcon, RemoteHost, Settings},
        updates::restart::Target,
        workspace::window_state::Record,
    };
    let remote = ws.endpoint().to_owned();
    ws.settings = Settings::update_committed(|s| {
        s.remote_hosts = vec![RemoteHost {
            id: "alpha".into(),
            name: "Lab Alpha".into(),
            address: remote.clone(),
            icon: HostIcon::Server,
            paused: false,
            home_key: Some("lab".into()),
            allow_script_questions: false,
            script_questions_identity: None,
        }];
    })
    .unwrap();
    let host = ws.settings.remote_control_source(&ws.local_server, &remote).unwrap();
    ws.remote_control.pin_host(Some(host.clone()));
    let mut target = Target::new(&host, "s1", Record::capture(window, cx));
    target.quiet = quiet;
    ws.start_opening(Opening::Restart(target));
    assert!(ws.pending_attach.as_ref().unwrap().active_id().is_some());
}

const SSH_HOST: &str = "ssh://lab@example.invalid/lab/rex.sock";

fn saved_ssh_workspace(
    name: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestAppContext, &tokio::runtime::Runtime),
) {
    use gpui_kit::{TestAppContext, VisualTestContext};
    use std::os::unix::fs::PermissionsExt;
    if !crate::workspace::tests::test_workspace_child(module_path!(), name, |child, home| {
        let ssh = home.join("ssh");
        std::fs::write(
            &ssh,
            r#"#!/usr/bin/python3 -I
import json, os, socket, sys
server = os.path.join(os.environ['HOME'], 'server.sock')
if os.path.exists(server):
    local = sys.argv[sys.argv.index('-L') + 1].split(':')[0]
    os.symlink(server, local)
    os.execl('/bin/sleep', 'sleep', '10')
with socket.socket(socket.AF_UNIX) as s:
    s.connect(os.environ['REX_ASKPASS_SOCKET'])
    question = dict(prompt='Lab Alpha', context=os.getenv('REX_ASKPASS_CONTEXT'))
    s.sendall((json.dumps(question) + '\n').encode())
    s.recv(128)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
        child.env("REX_SSH_COMMAND", ssh);
    }) {
        return;
    }
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let questions = crate::askpass::listen(rt.handle()).unwrap();
    app.update(|cx| {
        gpui_kit::init(cx);
        crate::askpass::route(questions, cx);
    });
    let handle = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), SSH_HOST, window, cx));
    VisualTestContext::from_window(handle.into(), &app).deactivate_window();
    app.simulate_window_visibility_change(handle.into(), gpui_kit::WindowVisibility::Hidden);
    handle.update(&mut app, |ws, _, _| ws.local_server = "/lab/local.sock".into()).unwrap();
    test(handle, &mut app, &rt);
}

fn wait_for_question(
    handle: WindowHandle<Workspace>,
    app: &mut gpui_kit::TestAppContext,
    rt: &tokio::runtime::Runtime,
    expected: bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while handle.update(app, |ws, _, _| ws.ssh_ask.is_some()).unwrap() != expected {
        assert!(Instant::now() < deadline, "expected SSH question: {expected}");
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
        app.run_until_parked();
    }
}

#[::core::prelude::v1::test]
fn quiet_restart_routes_saved_ssh_questions_without_activation() {
    saved_ssh_workspace("quiet_restart_routes_saved_ssh_questions_without_activation", |handle, app, rt| {
        handle.update(app, |ws, w, cx| open_saved_target(ws, w, cx, true)).unwrap();
        wait_for_question(handle, app, rt, true);
        assert!(app.update(|cx| cx.active_window().is_none()));
        handle.update(app, |ws, window, cx| ws.answer_ssh(false, window, cx)).unwrap();
    });
}

#[::core::prelude::v1::test]
fn quiet_restart_withdraws_a_cancelled_attach_question_before_retry() {
    saved_ssh_workspace("quiet_restart_withdraws_a_cancelled_attach_question_before_retry", |handle, app, rt| {
        handle.update(app, |ws, w, cx| open_saved_target(ws, w, cx, true)).unwrap();
        wait_for_question(handle, app, rt, true);
        handle.update(app, |ws, _, _| ws.pending_attach.as_mut().unwrap().suspend()).unwrap();
        wait_for_question(handle, app, rt, false);
        handle
            .update(app, |ws, _, _| {
                let retry = ws.pending_attach.as_ref().unwrap().target().unwrap();
                ws.start_attach(retry);
            })
            .unwrap();
        wait_for_question(handle, app, rt, true);
        assert_eq!(app.update(|cx| cx.active_window()), Some(handle.into()));
        handle.update(app, |ws, w, cx| ws.answer_ssh(false, w, cx)).unwrap();
    });
}

#[::core::prelude::v1::test]
fn quiet_restart_routes_automatic_ssh_reconnects_until_revealed() {
    use crate::workspace::tests::accept_test_stream;
    use rex_core::control::Control;
    saved_ssh_workspace("quiet_restart_routes_automatic_ssh_reconnects_until_revealed", |handle, app, rt| {
        let server = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("server.sock");
        let prompts = handle
            .update(app, |ws, _, _| {
                let (route, prompts) = crate::askpass::RestoredConnection::new(handle.window_id());
                ws.restored_ssh = Some(route);
                prompts
            })
            .unwrap();
        let (control, _events) = rt.block_on(async {
            let listener = tokio::net::UnixListener::bind(&server).unwrap();
            let connect = prompts.scope(Control::connect_as(SSH_HOST, "rex-gui"));
            let accept = async { accept_test_stream(listener.accept().await.unwrap().0, false).await };
            let (connected, peer) =
                tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(connect, accept) }).await.unwrap();
            std::fs::remove_file(server).unwrap();
            drop(peer);
            connected.unwrap()
        });
        wait_for_question(handle, app, rt, true);
        assert!(app.update(|cx| cx.active_window().is_none()));
        app.simulate_window_visibility_change(handle.into(), gpui_kit::WindowVisibility::Visible);
        handle.update(app, |ws, w, cx| ws.answer_ssh(false, w, cx)).unwrap();
        wait_for_question(handle, app, rt, true);
        assert_eq!(app.update(|cx| cx.active_window()), Some(handle.into()));
        control.close();
        wait_for_question(handle, app, rt, false);
    });
}

#[::core::prelude::v1::test]
fn restart_retry_checks_committed_hosts_before_contacting_the_peer() {
    restart_disk_change("restart_retry_checks_committed_hosts_before_contacting_the_peer", false);
}

#[::core::prelude::v1::test]
fn restart_rejects_an_attachment_after_a_committed_host_change() {
    restart_disk_change("restart_rejects_an_attachment_after_a_committed_host_change", true);
}

fn restart_disk_change(name: &str, in_flight: bool) {
    use crate::settings::Settings;
    if !crate::workspace::tests::test_workspace_child(module_path!(), name, |_, _| {}) {
        return;
    }
    for change in ["removed", "replaced", "paused"] {
        let mut app = gpui_kit::TestAppContext::single();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let remote = format!("http://{}", listener.local_addr().unwrap());
        let handle = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), &remote, window, cx));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        handle
            .update(&mut app, |ws, window, cx| {
                ws.local_server = "/lab/unavailable.sock".into();
                ws.msg_tx = tx;
                open_saved_restart(ws, window, cx);
                if !in_flight {
                    let pending = ws.pending_attach.as_mut().unwrap();
                    pending.suspend();
                    let retry = pending.target().unwrap();
                    ws.on_initial_failure(StartupFailure::exact(HostSwitchError::AttachFailed, retry));
                    assert!(ws.startup_failure().unwrap().actions.contains(&Action::Retry));
                }
            })
            .unwrap();
        let commit_change = || {
            // Another process saves the profile without broadcasting to this window.
            if change == "paused" {
                Settings::update_committed(|s| s.remote_hosts[0].paused = true).unwrap();
            } else {
                let original = Settings::load().remote_hosts.remove(0);
                Settings::update_committed(|s| s.remote_hosts.clear()).unwrap();
                if change == "replaced" {
                    let saved = Settings::update_committed(|s| s.remote_hosts.push(original.clone())).unwrap();
                    assert_ne!(saved.remote_hosts[0].script_questions_identity, original.script_questions_identity);
                }
            }
        };
        if in_flight {
            let (msg, _peer) = rt.block_on(async {
                let mut peer = accept_test_peer(&listener, false).await;
                bootstrap_reply(&mut peer, json!([{"session_id":"s1"}])).await;
                let attach = request(&mut peer, "session.attach").await;
                assert_eq!(attach["payload"]["session_id"], "s1");
                commit_change();
                let view =
                    json!({"session_id":"s1", "revision":1,"active_window_id":"w1","windows":[{"window_id":"w1"}]});
                respond(&mut peer, attach, json!({"view":view})).await;
                let confirm = request(&mut peer, "session.view").await;
                respond(&mut peer, confirm, view).await;
                (rx.recv().await.unwrap(), peer)
            });
            assert!(matches!(msg, Msg::Attached { .. }));
            handle.update(&mut app, |ws, _, cx| ws.on_msg(msg, cx)).unwrap();
        } else {
            commit_change();
            handle.update(&mut app, |ws, window, cx| ws.startup_failure_action(Action::Retry, window, cx)).unwrap();
            rt.block_on(async {
                assert!(tokio::time::timeout(Duration::from_millis(150), listener.accept()).await.is_err(), "{change}");
            });
        }
        handle
            .update(&mut app, |ws, _, _| {
                assert!(ws.installed_control().is_none(), "{change}");
                assert_eq!(ws.startup_failure().unwrap().actions, [Action::ChangeHost], "{change}");
                assert!(ws.pending_attach.as_ref().and_then(PendingAttach::active_id).is_none());
            })
            .unwrap();
    }
}

#[::core::prelude::v1::test]
fn restart_host_refresh_cannot_fall_back_during_attach_failure_or_retry() {
    if !crate::workspace::tests::test_workspace_child(
        module_path!(),
        "restart_host_refresh_cannot_fall_back_during_attach_failure_or_retry",
        |_, _| {},
    ) {
        return;
    }
    for phase in ["opening", "failed", "retry"] {
        let mut app = gpui_kit::TestAppContext::single();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let remote = "/lab/absent.sock";
        let handle = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), remote, window, cx));
        let changed = handle
            .update(&mut app, |ws, window, cx| {
                ws.local_server = format!("http://{}", listener.local_addr().unwrap());
                open_saved_restart(ws, window, cx);
                if phase != "opening" {
                    let pending = ws.pending_attach.as_mut().unwrap();
                    pending.suspend();
                    let retry = pending.target().unwrap();
                    ws.on_initial_failure(StartupFailure::exact(HostSwitchError::AttachFailed, retry));
                    if phase == "retry" {
                        ws.startup_failure_action(Action::Retry, window, cx);
                        assert!(ws.pending_attach.as_ref().unwrap().active_id().is_some());
                    }
                }
                let mut next = ws.settings.clone();
                match phase {
                    "opening" => next.remote_hosts.clear(),
                    "failed" => next.remote_hosts[0].script_questions_identity = Some("second".into()),
                    _ => next.remote_hosts[0].paused = true,
                }
                next
            })
            .unwrap();
        app.update(|cx| crate::settings_window::publish_host_settings(changed, None, cx));
        // An empty inventory makes any default fallback request a new shell.
        rt.block_on(async {
            if let Ok(mut peer) =
                tokio::time::timeout(Duration::from_millis(250), accept_test_peer(&listener, false)).await
            {
                bootstrap_reply(&mut peer, json!([])).await;
                assert_no_session_request(&mut peer).await;
            }
        });
        handle
            .update(&mut app, |ws, window, cx| {
                assert!(ws.switches.host.is_none());
                assert_eq!(ws.startup_failure().unwrap().actions, [Action::ChangeHost], "{phase}");
                ws.startup_failure_action(Action::Retry, window, cx);
                assert!(ws.pending_attach.as_ref().and_then(PendingAttach::active_id).is_none());
            })
            .unwrap();
    }
}

#[::core::prelude::v1::test]
fn restart_missing_session_offers_exact_retry_only_in_the_affected_window() {
    use crate::workspace::window_state::Record;
    use gpui_kit::{TestAppContext, VisualTestContext};
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let local = "/lab/server.sock";
    let other = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), local, window, cx));
    let _peer = other.update(&mut app, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
    let window = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), local, window, cx));
    let retry = window
        .update(&mut app, |ws, window, cx| {
            let target = crate::updates::restart::Target::new(
                ws.remote_control.host().unwrap(),
                "missing",
                Record::capture(window, cx),
            );
            ws.start_opening(Opening::Restart(target));
            let pending = ws.pending_attach.as_mut().unwrap();
            pending.suspend();
            pending.target().unwrap()
        })
        .unwrap();
    // An unrelated first row, even one with the old ID as its label, must not win.
    let failure = rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"other", "label":"missing"}])).await;
            assert_no_session_request(&mut peer).await;
        };
        let mut outcome = None;
        let argv = ["lab".into()];
        let (result, ()) =
            tokio::join!(attempt(&endpoint, None, Progress::new(retry.clone()), Some(&argv), &mut outcome), server);
        result.err().unwrap()
    });
    assert_eq!(failure.retry, retry);
    window
        .update(&mut app, |ws, _, cx| {
            ws.on_initial_failure(*failure);
            assert_eq!(ws.startup_failure().unwrap().actions, [Action::Retry, Action::ChangeHost]);
            cx.notify();
        })
        .unwrap();
    for (handle, shown) in [(window, true), (other, false)] {
        let mut view = VisualTestContext::from_window(handle.into(), &app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(view.debug_bounds("startup-recovery").is_some(), shown);
    }
}

#[::core::prelude::v1::test]
fn exact_openings_attach_and_confirm_only_the_selected_destination() {
    use crate::workspace::ExactOpening;
    use session::HostTarget::*;

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        for target in [
            ExactSession { id: "chosen".into(), label: "Work".into() },
            ExactTab { id: "chosen".into(), label: "Work".into(), window: "wanted".into() },
            ExactPane { id: "chosen".into(), label: "Work".into(), block: "pane".into() },
        ] {
            for found in [true, false] {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let retry = RetryTarget::Original(Opening::Exact(ExactOpening::from_target(&target).unwrap()));
                let server = async {
                    let mut peer = accept_test_peer(&listener, false).await;
                    let session_missing = !found && matches!(target, ExactSession { .. });
                    let mut rows = json!([{"session_id":"other", "label":"Other"}]);
                    if !session_missing {
                        rows.as_array_mut().unwrap().push(json!({"session_id":"chosen", "label":"Work"}));
                    } else {
                        // An empty inventory must also never lead to creation of main.
                        rows = json!([]);
                    }
                    bootstrap_reply(&mut peer, rows).await;
                    if !session_missing {
                        let attach = request(&mut peer, "session.attach").await;
                        assert_eq!(attach["payload"], json!({"session_id":"chosen"}));
                        let mut view = json!({"session_id":"chosen", "revision":1, "active_window_id":"previous",
                            "windows":[{"window_id":"previous"}]});
                        if found {
                            view["windows"].as_array_mut().unwrap().push(json!({"window_id":"wanted", "focused_block_id":"pane",
                                "layers":[{"blocks":[{"block_id":"pane", "flavor":"com.superlogical.terminal.shell"}]}]}));
                        }
                        respond(&mut peer, attach, json!({"view":view})).await;
                        match &target {
                            ExactSession { .. } => {}
                            ExactTab { .. } => {
                                let focus = request(&mut peer, "session.focus_window").await;
                                assert_eq!(focus["payload"], json!({"session_id":"chosen", "window_id":"wanted"}));
                                if found {
                                    respond(&mut peer, focus, json!({})).await;
                                } else {
                                    refuse(&mut peer, focus, "window_not_found").await;
                                }
                            }
                            ExactPane { .. } if found => {
                                let focus = request(&mut peer, "session.focus_block").await;
                                assert_eq!(focus["payload"], json!({"session_id":"chosen", "block_id":"pane"}));
                                respond(&mut peer, focus, json!({})).await;
                            }
                            ExactPane { .. } => {}
                            _ => unreachable!(),
                        }
                        if found || matches!(target, ExactTab { .. }) {
                            if found && !matches!(target, ExactSession { .. }) {
                                view["active_window_id"] = json!("wanted");
                            }
                            let confirm = request(&mut peer, "session.view").await;
                            assert_eq!(confirm["payload"], json!({"session_id":"chosen"}));
                            respond(&mut peer, confirm, view).await;
                        }
                    }
                    assert_no_session_request(&mut peer).await;
                };
                let client = async {
                    let mut outcome = None;
                    match attempt(&endpoint, None, Progress::new(retry.clone()), None, &mut outcome).await {
                        Ok((attached, warning)) => {
                            assert!(found, "a missing destination must not fall back");
                            assert!(warning.is_none());
                            assert_eq!(attached.session_id, "chosen");
                            assert_eq!(outcome, Some(AttachOutcome::Replied));
                            if !matches!(target, ExactSession { .. }) {
                                assert_eq!(attached.view["active_window_id"], "wanted");
                            }
                            attached.ctl.close();
                        }
                        Err(failure) => {
                            assert!(!found, "{target:?}: {failure:?}");
                            assert!(failure.detail.contains(match target {
                                ExactSession { .. } => "session no longer exists",
                                ExactTab { .. } => "tab has closed or moved",
                                _ => "Could not confirm selection",
                            }));
                        }
                    }
                };
                tokio::join!(server, client);
            }
        }
    });
}

#[::core::prelude::v1::test]
fn lost_exact_focus_reply_is_not_retried() {
    use crate::workspace::ExactOpening;

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"chosen", "label":"Work"}])).await;
            let attach = request(&mut peer, "session.attach").await;
            respond(&mut peer, attach, json!({"view":{"session_id":"chosen", "revision":1}})).await;
            let _ = request(&mut peer, "session.focus_window").await;
            peer.close(None).await.unwrap();
        };
        let client = async {
            let target =
                session::HostTarget::ExactTab { id: "chosen".into(), label: "Work".into(), window: "tab".into() };
            let retry = RetryTarget::Original(Opening::Exact(ExactOpening::from_target(&target).unwrap()));
            let Err(failure) = attempt(&endpoint, None, Progress::new(retry), None, &mut None).await else {
                panic!("selection with no reply must not be installed");
            };
            assert_eq!(failure.retry, RetryTarget::Unconfirmed(Unconfirmed::ExactFocus));
            assert!(!failure.presentation("Lab", &endpoint, false).actions.contains(&Action::Retry));
        };
        tokio::join!(server, client);
        assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err());
    });
}

fn named(query: &str) -> Progress {
    Progress::new(RetryTarget::Original(Opening::Pick(Some(query.into()))))
}

fn resolution(id: &str) -> Value {
    json!({"results":[{"query":id, "status":"resolved", "target":{
        "kind":"session", "session_id":id, "label":"work"
    }}]})
}

async fn resolver_request(peer: &mut super::super::tests::TestPeer, id: &str) -> Value {
    let req = request(peer, "target.resolve").await;
    assert_eq!(req["payload"], json!({"kinds":["session"], "queries":[id]}));
    req
}

async fn bootstrap_reply(peer: &mut super::super::tests::TestPeer, rows: Value) {
    let req = request(peer, "session.bootstrap").await;
    respond(peer, req, json!({"attach_all":{"sessions":rows}})).await;
}

async fn refuse(peer: &mut super::super::tests::TestPeer, request: Value, code: &str) {
    let reply = json!({"type":"response", "id":request["id"], "seq":0, "error":{
        "code":code, "message":"private server description"
    }});
    peer.send(Message::text(reply.to_string())).await.unwrap();
}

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

async fn respond(peer: &mut super::super::tests::TestPeer, request: Value, result: Value) {
    let reply = json!({"type":"response", "id":request["id"], "seq":0, "payload":result});
    peer.send(Message::text(reply.to_string())).await.unwrap();
}

#[tokio::test]
async fn new_window_uses_the_default_folder_but_startup_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_str().unwrap();
    for opening in [Opening::NewSession(Box::default()), Opening::Pick(None)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let expected = matches!(opening, Opening::NewSession(_)).then_some(folder);
        let server = async {
            let mut peer = accept_test_peer(&listener, false).await;
            let req = request(&mut peer, "session.bootstrap").await;
            respond(&mut peer, req, json!({"attach_all":{"sessions":[]}})).await;
            let req = request(&mut peer, "session.create").await;
            assert_eq!(req["payload"]["initial_windows"][0]["layout"]["block"]["options"]["cwd"].as_str(), expected);
            respond(&mut peer, req, json!({"session_id":"new"})).await;
            let req = request(&mut peer, "session.attach").await;
            respond(&mut peer, req, json!({"view":{}})).await;
            peer
        };
        let client = async {
            let target = Progress::new(RetryTarget::Original(opening));
            let shell = StartupShell { folder: Some(folder), ..StartupShell::default() };
            let (attachment, notice) =
                attempt_with_shell(&endpoint, None, target, WorkspaceRole::Normal, shell, &mut None).await.unwrap();
            assert_eq!(attachment.session_id, "new");
            assert!(notice.is_none());
            attachment.ctl.close();
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            tokio::join!(server, client);
        })
        .await
        .unwrap();
    }
}

#[::core::prelude::v1::test]
fn a_launch_sends_its_command_folder_and_title_with_the_first_terminal() {
    use crate::launch_request::Shell;

    let startup = vec!["/bin/zsh".to_owned(), "-l".to_owned()];
    let command = vec!["sh".to_owned(), "-c".to_owned(), "echo ready; exec sleep 600".to_owned()];
    let default_dir = tempfile::tempdir().unwrap();
    let default_folder = default_dir.path().to_str().unwrap();
    let cases = [
        // -e replaces Startup command and starts in the folder it was given.
        (
            Shell {
                command: Some(command.clone()),
                cwd: Some("/lab/alpha".into()),
                launched: true,
                ..Shell::default()
            },
            Some(json!(command)),
            Some("/lab/alpha"),
            None,
        ),
        (
            Shell {
                command: Some(command.clone()),
                hold: true,
                launched: true,
                cwd: Some("/lab/alpha".into()),
                ..Shell::default()
            },
            Some(json!(command)),
            Some("/lab/alpha"),
            None,
        ),
        // --dir alone keeps Startup command, as any new terminal does.
        (Shell { cwd: Some("/lab/beta".into()), ..Shell::default() }, Some(json!(startup)), Some("/lab/beta"), None),
        // Without --dir, Default folder applies as for any new window.
        (
            Shell { label: Some("Lab Gamma".into()), ..Shell::default() },
            Some(json!(startup)),
            Some(default_folder),
            Some("Lab Gamma"),
        ),
    ];
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        for (shell, argv, cwd, label) in cases {
            let exit = shell.hold.then(|| json!({"on_completion": false}));
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = async {
                let mut peer = accept_test_peer(&listener, false).await;
                let req = request(&mut peer, "session.bootstrap").await;
                respond(&mut peer, req, json!({"attach_all":{"sessions":[{"session_id":"old","label":"main"}]}})).await;
                let req = request(&mut peer, "session.create").await;
                let payload = &req["payload"];
                let options = &payload["initial_windows"][0]["layout"]["block"]["options"];
                assert_eq!(options.get("command"), argv.as_ref());
                assert_eq!(options.get("exit"), exit.as_ref());
                assert_eq!(options.get("cwd").and_then(Value::as_str), cwd);
                assert_eq!(payload.get("label").and_then(Value::as_str), label);
                respond(&mut peer, req, json!({"session_id":"new"})).await;
                let req = request(&mut peer, "session.attach").await;
                respond(&mut peer, req, json!({"view":{}})).await;
                peer
            };
            let client = async {
                let target = Progress::new(RetryTarget::Original(Opening::NewSession(Box::new(shell))));
                let shell = StartupShell { argv: Some(&startup), folder: Some(default_folder) };
                let (attachment, notice) =
                    attempt_with_shell(&endpoint, None, target, WorkspaceRole::Normal, shell, &mut None).await.unwrap();
                assert!(notice.is_none());
                assert_eq!(attachment.session_id, "new");
                attachment.ctl.close();
            };
            tokio::time::timeout(Duration::from_secs(8), async {
                tokio::join!(server, client);
            })
            .await
            .unwrap();
        }
    });
}

#[::core::prelude::v1::test]
fn create_reply_without_a_usable_id_suppresses_startup_retry() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        for reply in [json!({}), json!({"session_id":"  "})] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = async {
                let mut peer = accept_test_peer(&listener, false).await;
                let req = request(&mut peer, "session.bootstrap").await;
                respond(&mut peer, req, json!({"attach_all":{"sessions":[]}})).await;
                let req = request(&mut peer, "session.create").await;
                respond(&mut peer, req, reply).await;
                let req = request(&mut peer, "session.list").await;
                respond(&mut peer, req, json!({"sessions":[{"session_id":"possible"}]})).await;
                let closed = tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap();
                assert!(matches!(closed, Some(Ok(Message::Close(_)))));
            };
            let client = async {
                let target = Progress::new(RetryTarget::Original(Opening::NewSession(Box::default())));
                let Err(failure) = attempt(&endpoint, None, target, None, &mut None).await else {
                    panic!("create was confirmed")
                };
                assert_eq!(failure.retry, RetryTarget::Unconfirmed(Unconfirmed::Create));
                assert!(!failure.presentation("Lab", &endpoint, false).actions.contains(&Action::Retry));
            };
            tokio::time::timeout(Duration::from_secs(8), async {
                tokio::join!(server, client);
            })
            .await
            .unwrap();
        }
    });
}

#[::core::prelude::v1::test]
fn retry_attaches_exact_created_session_even_when_the_list_disagrees() {
    assert_retry_keeps_exact_target(true);
}

#[::core::prelude::v1::test]
fn retry_attaches_exact_selected_session_even_when_the_list_disagrees() {
    assert_retry_keeps_exact_target(false);
}

fn assert_retry_keeps_exact_target(create: bool) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = async {
            let mut peer = accept_test_peer(&listener, false).await;
            let req = request(&mut peer, "session.bootstrap").await;
            if create {
                respond(&mut peer, req, json!({"attach_all":{"sessions":[]}})).await;
                let req = request(&mut peer, "session.create").await;
                respond(&mut peer, req, json!({"session_id":"confirmed"})).await;
            } else {
                respond(&mut peer, req, json!({"attach_all":{"sessions":[{"session_id":"confirmed"}]}})).await;
            }
            let req = request(&mut peer, "session.attach").await;
            assert_eq!(req["payload"]["session_id"], "confirmed");
            peer.send(Message::text(json!({"type":"response", "id":req["id"], "seq":0, "error":{"code":"busy", "message":"raw server frame"}}).to_string())).await.unwrap();
            let mut retry = accept_test_peer(&listener, false).await;
            let req = request(&mut retry, "session.bootstrap").await;
            respond(&mut retry, req, json!({"attach_all":{"sessions":[{"session_id":"substitute"}]}})).await;
            let req = request(&mut retry, "session.attach").await;
            assert_eq!(req["payload"]["session_id"], "confirmed");
            respond(&mut retry, req, json!({"view":{}})).await;
            // Keep the socket open until the attempt receives the final reply.
            retry
        };
        let client = async {
            let opening = if create { Opening::NewSession(Box::default()) } else { Opening::Restore("confirmed".into()) };
            let first = Progress::new(RetryTarget::Original(opening));
            let Err(failure) = attempt(&endpoint, None, first, None, &mut None).await else { panic!("first attach did not fail") };
            let expected = if create {
                RetryTarget::CreatedSession("confirmed".into())
            } else {
                RetryTarget::ExactSession("confirmed".into())
            };
            assert_eq!(failure.retry, expected);
            assert!(!failure.detail.contains("raw server frame"));
            let (attached, _) = attempt(&endpoint, None, Progress::new(failure.retry), None, &mut None).await.unwrap();
            assert_eq!(attached.session_id, "confirmed");
            attached.ctl.close();
        };
        tokio::time::timeout(Duration::from_secs(8), async { tokio::join!(server, client); }).await.unwrap();
    });
}

#[::core::prelude::v1::test]
fn quick_offline_startup_does_not_fall_back_to_this_computer() {
    with_test_workspace(module_path!(), "quick_offline_startup_does_not_fall_back_to_this_computer", |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let local = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let missing = crate::last_session::state_dir().unwrap().join("missing.sock");
        let workspace = startup_fixture_at(cx, rt.handle(), missing.to_str().unwrap());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        workspace
            .update(cx, |ws, _, _| {
                ws.msg_tx = tx;
                ws.local_server = format!("http://{}", local.local_addr().unwrap());
                ws.start_opening(Opening::QuickTerminal);
                ws.falls_back = true;
            })
            .unwrap();
        let failure =
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(4), rx.recv()).await.unwrap().unwrap() });
        workspace
            .update(cx, |ws, _, cx| {
                ws.on_msg(failure, cx);
                let ui = ws.startup_failure().unwrap();
                assert!(ui.actions.contains(&Action::Retry));
                assert!(!ui.actions.contains(&Action::ChangeHost));
                assert!(!ui.detail.contains("Switch Host"));
                assert!(ws.switches.host.is_none());
            })
            .unwrap();
        assert!(rt.block_on(async { tokio::time::timeout(Duration::from_millis(100), local.accept()).await }).is_err());
    });
}

#[::core::prelude::v1::test]
fn quick_create_denied_attach_retries_only_the_confirmed_id() {
    with_test_workspace(module_path!(), "quick_create_denied_attach_retries_only_the_confirmed_id", |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (workspace, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        let failed = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"other","label":"main"}])).await;
            let create = request(&mut peer, "session.create").await;
            assert_eq!(create["payload"]["label"], "quick-terminal");
            respond(&mut peer, create, json!({"session_id":"made"})).await;
            let attach = request(&mut peer, "session.attach").await;
            assert_eq!(attach["payload"]["session_id"], "made");
            refuse(&mut peer, attach, "busy").await;
            rx.recv().await.unwrap()
        });
        assert!(quick_session::load_target(&endpoint).unwrap().attached().is_none());
        workspace
            .update(cx, |ws, window, cx| {
                ws.on_msg(failed, cx);
                let ui = ws.startup_failure().unwrap();
                assert!(!ui.actions.contains(&Action::ChangeHost));
                assert!(ui.actions.contains(&Action::Retry));
                ws.startup_failure_action(Action::Retry, window, cx);
            })
            .unwrap();
        let denied = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"made","label":"quick-terminal"}])).await;
            let attach = request(&mut peer, "session.attach").await;
            assert_eq!(attach["payload"]["session_id"], "made");
            refuse(&mut peer, attach, "busy").await;
            rx.recv().await.unwrap()
        });
        workspace
            .update(cx, |ws, window, cx| {
                ws.on_msg(denied, cx);
                window.remove_window();
            })
            .unwrap();
        let (workspace, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        let (attached, _peer) = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(
                &mut peer,
                json!([{"session_id":"other","label":"quick-terminal"},{"session_id":"made","label":"renamed"}]),
            )
            .await;
            let attach = request(&mut peer, "session.attach").await;
            assert_eq!(attach["payload"]["session_id"], "made");
            respond(&mut peer, attach, json!({"view":{}})).await;
            (rx.recv().await.unwrap(), peer)
        });
        workspace
            .update(cx, |ws, _, cx| {
                ws.on_msg(attached, cx);
                assert_eq!(ws.shown_id(), "made");
            })
            .unwrap();
        assert_eq!(quick_session::load_target(&endpoint).unwrap().attached(), Some(("made", None)));
    });
}

#[::core::prelude::v1::test]
fn quick_confirmed_id_save_retries_after_file_sync_failure() {
    quick_retry_save("quick_confirmed_id_save_retries_after_file_sync_failure", false);
}

#[::core::prelude::v1::test]
fn quick_confirmed_id_save_retries_after_directory_sync_failure() {
    quick_retry_save("quick_confirmed_id_save_retries_after_directory_sync_failure", true);
}

fn quick_retry_save(name: &str, directory: bool) {
    with_test_workspace(module_path!(), name, move |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (workspace, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        let failed = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([])).await;
            let create = request(&mut peer, "session.create").await;
            quick_session::FAIL_SYNC_DIRECTORY.set(Some(directory));
            respond(&mut peer, create, json!({"session_id":"made"})).await;
            assert_no_session_request(&mut peer).await;
            quick_session::FAIL_SYNC_DIRECTORY.set(None);
            rx.recv().await.unwrap()
        });
        workspace
            .update(cx, |ws, window, cx| {
                ws.on_msg(failed, cx);
                let ui = ws.startup_failure().unwrap();
                assert!(ui.detail.contains("could not save"), "{}", ui.detail);
                assert!(ui.actions.contains(&Action::Retry));
                ws.startup_failure_action(Action::Retry, window, cx);
            })
            .unwrap();
        rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(
                &mut peer,
                json!([{"session_id":"other","label":"quick-terminal"},{"session_id":"made","label":"renamed"}]),
            )
            .await;
            let attach = request(&mut peer, "session.attach").await;
            assert_eq!(attach["payload"]["session_id"], "made");
            refuse(&mut peer, attach, "busy").await;
            rx.recv().await.unwrap();
        });
        let target = quick_session::load_target(&endpoint).unwrap();
        assert!(target.attached().is_none());
        let rows = [SessionEntry { id: "made".into(), label: "renamed".into() }];
        assert_eq!(target.choose_target(&rows).unwrap(), InitialSession::Attach("made"));
    });
}

#[::core::prelude::v1::test]
fn quick_pending_id_retires_on_session_not_found() {
    quick_destroyed_before_attach("quick_pending_id_retires_on_session_not_found", true);
}

#[::core::prelude::v1::test]
fn quick_pending_id_retires_when_missing_from_inventory() {
    quick_destroyed_before_attach("quick_pending_id_retires_when_missing_from_inventory", false);
}

fn quick_destroyed_before_attach(name: &str, missing_at_attach: bool) {
    with_test_workspace(module_path!(), name, move |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (workspace, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        let failed = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([])).await;
            let create = request(&mut peer, "session.create").await;
            respond(&mut peer, create, json!({"session_id":"made"})).await;
            let attach = request(&mut peer, "session.attach").await;
            refuse(&mut peer, attach, if missing_at_attach { "session_not_found" } else { "busy" }).await;
            rx.recv().await.unwrap()
        });
        workspace
            .update(cx, |ws, window, cx| {
                ws.on_msg(failed, cx);
                if !missing_at_attach {
                    ws.startup_failure_action(Action::Retry, window, cx);
                }
            })
            .unwrap();
        if !missing_at_attach {
            let missing = rt.block_on(async {
                let mut peer = accept_test_peer(&listener, false).await;
                bootstrap_reply(&mut peer, json!([])).await;
                assert_no_session_request(&mut peer).await;
                rx.recv().await.unwrap()
            });
            workspace.update(cx, |ws, _, cx| ws.on_msg(missing, cx)).unwrap();
        }
        workspace
            .update(cx, |ws, window, _| {
                assert!(!ws.startup_failure().unwrap().actions.contains(&Action::Retry));
                window.remove_window();
            })
            .unwrap();
        let (_new, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([])).await;
            let create = request(&mut peer, "session.create").await;
            refuse(&mut peer, create, "busy").await;
            rx.recv().await.unwrap();
        });
    });
}

fn quick_workspace(
    cx: &mut App,
    rt: &tokio::runtime::Handle,
    endpoint: &str,
) -> (WindowHandle<Workspace>, tokio::sync::mpsc::UnboundedReceiver<Msg>) {
    let workspace = startup_fixture_at(cx, rt, endpoint);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    workspace
        .update(cx, |ws, _, _| {
            ws.msg_tx = tx;
            ws.start_opening(Opening::QuickTerminal);
        })
        .unwrap();
    (workspace, rx)
}

#[::core::prelude::v1::test]
fn quick_old_retry_cannot_replace_another_windows_unanswered_create() {
    with_test_workspace(module_path!(), "quick_old_retry_cannot_replace_another_windows_unanswered_create", |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (a, mut first) = quick_workspace(cx, rt.handle(), &endpoint);
        let failed = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"old","label":"quick-terminal"}])).await;
            let attach = request(&mut peer, "session.attach").await;
            assert_eq!(attach["payload"]["session_id"], "old");
            refuse(&mut peer, attach, "busy").await;
            first.recv().await.unwrap()
        });
        a.update(cx, |ws, _, cx| ws.on_msg(failed, cx)).unwrap();

        let (b, mut second) = quick_workspace(cx, rt.handle(), &endpoint);
        let lost = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"old","label":"renamed"}])).await;
            request(&mut peer, "session.create").await;
            drop(peer);
            let lost = second.recv().await.unwrap();
            let mut resumed = accept_test_peer(&listener, true).await;
            let list = request(&mut resumed, "session.list").await;
            respond(&mut resumed, list, json!({"sessions":[]})).await;
            assert_no_session_request(&mut resumed).await;
            lost
        });
        b.update(cx, |ws, _, cx| ws.on_msg(lost, cx)).unwrap();
        assert!(quick_session::load_target(&endpoint).unwrap().unresolved());
        a.update(cx, |ws, window, cx| ws.startup_failure_action(Action::Retry, window, cx)).unwrap();
        let stale = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"old","label":"renamed"}])).await;
            assert_no_session_request(&mut peer).await;
            first.recv().await.unwrap()
        });
        a.update(cx, |ws, _, cx| {
            ws.on_msg(stale, cx);
            assert!(!ws.startup_failure().unwrap().actions.contains(&Action::Retry));
        })
        .unwrap();
        quick_session::forget_if_current(&endpoint, "old").unwrap();
        assert!(quick_session::load_target(&endpoint).unwrap().choose_target(&[]).is_err());
    });
}

#[::core::prelude::v1::test]
fn quick_lost_create_reopens_read_only() {
    uncertain_quick_create("quick_lost_create_reopens_read_only", false);
}

#[::core::prelude::v1::test]
fn quick_close_before_create_reply_reopens_read_only() {
    uncertain_quick_create("quick_close_before_create_reply_reopens_read_only", true);
}

fn uncertain_quick_create(name: &str, close: bool) {
    with_test_workspace(module_path!(), name, move |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (workspace, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        let mut peer = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"other","label":"main"}])).await;
            let create = request(&mut peer, "session.create").await;
            assert_eq!(create["payload"]["label"], "quick-terminal");
            peer
        });
        if close {
            workspace.update(cx, |_, window, _| window.remove_window()).unwrap();
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(4), rx.recv()).await.unwrap() });
        } else {
            drop(peer);
            let failed =
                rt.block_on(async { tokio::time::timeout(Duration::from_secs(4), rx.recv()).await.unwrap().unwrap() });
            workspace
                .update(cx, |ws, window, cx| {
                    ws.on_msg(failed, cx);
                    let ui = ws.startup_failure().unwrap();
                    assert!(!ui.actions.contains(&Action::Retry));
                    assert!(!ui.tooltip().contains("Change Host"));
                    window.remove_window();
                })
                .unwrap();
            peer = rt.block_on(accept_test_peer(&listener, true));
            rt.block_on(async {
                let list = request(&mut peer, "session.list").await;
                respond(&mut peer, list, json!({"sessions":[]})).await;
                assert_no_session_request(&mut peer).await;
            });
        }
        assert!(quick_session::load_target(&endpoint).unwrap().unresolved());
        rt.block_on(async {
            for rows in [
                json!([]),
                json!([{"session_id":"a","label":"quick-terminal"},{"session_id":"b","label":"quick-terminal"}]),
                json!([{"session_id":"other","label":"main"},{"session_id":"a","label":"quick-terminal"}]),
            ] {
                let unique = rows[0]["label"] == "main";
                let server = async {
                    let mut peer = accept_test_peer(&listener, false).await;
                    bootstrap_reply(&mut peer, rows).await;
                    if unique {
                        let attach = request(&mut peer, "session.attach").await;
                        assert_eq!(attach["payload"]["session_id"], "a");
                        respond(&mut peer, attach, json!({"view":{}})).await;
                    } else {
                        assert_no_session_request(&mut peer).await;
                    }
                    peer
                };
                let client = async {
                    let progress = Progress::new(RetryTarget::Original(Opening::QuickTerminal));
                    let result = attempt_with_shell(
                        &endpoint,
                        None,
                        progress,
                        WorkspaceRole::Quick,
                        StartupShell::default(),
                        &mut None,
                    )
                    .await;
                    assert_eq!(result.is_ok(), unique);
                    if let Err(failure) = result {
                        let ui = failure.presentation_for("Lab", &endpoint, false, WorkspaceRole::Quick);
                        assert!(!ui.actions.contains(&Action::Retry));
                        assert!(ui.detail.contains("exactly one"));
                    }
                };
                tokio::time::timeout(Duration::from_secs(8), async {
                    tokio::join!(server, client);
                })
                .await
                .unwrap();
            }
        });
        // A reply still waiting in the window queue is not attachment evidence.
        assert!(quick_session::load_target(&endpoint).unwrap().unresolved());
    });
}

#[::core::prelude::v1::test]
fn quick_array_state_is_not_an_empty_profile() {
    quick_storage_failure("quick_array_state_is_not_an_empty_profile", Some("[{}]".into()), None);
}

#[::core::prelude::v1::test]
fn quick_duplicate_endpoint_cannot_hide_a_pending_create() {
    let key = "a".repeat(64);
    let duplicate = format!(
        r#"{{"hosts":{{"{key}":{{"generation":1,"record":{{"state":"pending","session_id":null}}}},"{key}":{{"generation":2,"record":{{"state":"vacant"}}}}}}}}"#
    );
    quick_storage_failure("quick_duplicate_endpoint_cannot_hide_a_pending_create", Some(duplicate), None);
}

#[::core::prelude::v1::test]
fn quick_array_entry_is_not_a_vacant_record() {
    let key = "a".repeat(64);
    let bad = format!(r#"{{"hosts":{{"{key}":[1,{{"state":"vacant"}}]}}}}"#);
    quick_storage_failure("quick_array_entry_is_not_a_vacant_record", Some(bad), None);
}

#[::core::prelude::v1::test]
fn quick_array_record_is_not_vacant() {
    let bad = json!({"hosts": {("a".repeat(64)): {"generation": 1, "record": ["vacant"]}}});
    quick_storage_failure("quick_array_record_is_not_vacant", Some(bad.to_string()), None);
}

#[::core::prelude::v1::test]
fn quick_vacant_record_cannot_hide_a_session_id() {
    let key = "a".repeat(64);
    let bad =
        format!(r#"{{"hosts":{{"{key}":{{"generation":1,"record":{{"state":"vacant","session_id":"made"}}}}}}}}"#);
    quick_storage_failure("quick_vacant_record_cannot_hide_a_session_id", Some(bad), None);
}

#[::core::prelude::v1::test]
fn quick_failed_marker_file_sync_prevents_create() {
    quick_storage_failure("quick_failed_marker_file_sync_prevents_create", None, Some(false));
}

#[::core::prelude::v1::test]
fn quick_failed_marker_directory_sync_prevents_create() {
    quick_storage_failure("quick_failed_marker_directory_sync_prevents_create", None, Some(true));
}

fn quick_storage_failure(name: &str, malformed: Option<String>, fail_directory_sync: Option<bool>) {
    with_test_workspace(module_path!(), name, move |_, _| {
        let path = crate::last_session::state_dir().unwrap().join("quick-terminal.json");
        if let Some(bytes) = &malformed {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
        }
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = async {
                let mut peer = accept_test_peer(&listener, false).await;
                if malformed.is_none() {
                    bootstrap_reply(&mut peer, json!([])).await;
                }
                assert_no_session_request(&mut peer).await;
            };
            let client = async {
                quick_session::FAIL_SYNC_DIRECTORY.set(fail_directory_sync);
                let progress = Progress::new(RetryTarget::Original(Opening::QuickTerminal));
                let result = attempt_with_shell(
                    &endpoint,
                    None,
                    progress,
                    WorkspaceRole::Quick,
                    StartupShell::default(),
                    &mut None,
                )
                .await;
                quick_session::FAIL_SYNC_DIRECTORY.set(None);
                assert!(result.is_err());
            };
            tokio::time::timeout(Duration::from_secs(8), async {
                tokio::join!(server, client);
            })
            .await
            .unwrap();
            if let Some(bytes) = &malformed {
                assert_eq!(&std::fs::read_to_string(&path).unwrap(), bytes);
            } else if fail_directory_sync == Some(true) {
                assert!(quick_session::load_target(&endpoint).unwrap().unresolved());
            } else {
                assert!(!path.exists());
            }
        });
    });
}

#[::core::prelude::v1::test]
fn quick_refusal_clears_the_marker_but_failed_storage_sends_nothing() {
    with_test_workspace(module_path!(), "quick_refusal_clears_the_marker_but_failed_storage_sends_nothing", |_, _| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            for writable in [true, false] {
                let server = async {
                    let mut peer = accept_test_peer(&listener, false).await;
                    if !writable {
                        let lock = crate::last_session::state_dir().unwrap().join("quick-terminal.lock");
                        std::fs::remove_file(&lock).unwrap();
                        std::fs::create_dir(lock).unwrap();
                    }
                    bootstrap_reply(&mut peer, json!([{"session_id":"other","label":"main"}])).await;
                    if writable {
                        let create = request(&mut peer, "session.create").await;
                        let options = &create["payload"]["initial_windows"][0]["layout"]["block"]["options"];
                        assert!(options.get("command").is_none() && options.get("cwd").is_none());
                        refuse(&mut peer, create, "busy").await;
                    }
                    assert_no_session_request(&mut peer).await;
                };
                let client = async {
                    let progress = Progress::new(RetryTarget::Original(Opening::QuickTerminal));
                    let shell = StartupShell { argv: Some(&["override".into()]), folder: Some("/lab") };
                    assert!(
                        attempt_with_shell(&endpoint, None, progress, WorkspaceRole::Quick, shell, &mut None)
                            .await
                            .is_err()
                    );
                };
                tokio::time::timeout(Duration::from_secs(8), async {
                    tokio::join!(server, client);
                })
                .await
                .unwrap();
                assert!(!quick_session::load_target(&endpoint).unwrap().unresolved());
            }
        });
    });
}

#[derive(Clone, Copy)]
enum CreateReply {
    Lost { resumed: bool },
    Confirmed,
    Refused,
}

#[::core::prelude::v1::test]
fn lost_remembered_host_create_does_not_fall_back_to_an_empty_local_server() {
    remembered_host_create(
        "lost_remembered_host_create_does_not_fall_back_to_an_empty_local_server",
        CreateReply::Lost { resumed: true },
    );
}

#[::core::prelude::v1::test]
fn lost_remembered_host_create_does_not_reconcile_on_a_fresh_client() {
    remembered_host_create(
        "lost_remembered_host_create_does_not_reconcile_on_a_fresh_client",
        CreateReply::Lost { resumed: false },
    );
}

#[::core::prelude::v1::test]
fn remembered_host_attach_refusal_does_not_fall_back_after_a_confirmed_create() {
    remembered_host_create(
        "remembered_host_attach_refusal_does_not_fall_back_after_a_confirmed_create",
        CreateReply::Confirmed,
    );
}

#[::core::prelude::v1::test]
fn remembered_host_create_refusal_still_falls_back() {
    remembered_host_create("remembered_host_create_refusal_still_falls_back", CreateReply::Refused);
}

fn remembered_host_create(name: &str, reply: CreateReply) {
    with_test_workspace(module_path!(), name, move |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (remote, local) = rt.block_on(async {
            (TcpListener::bind("127.0.0.1:0").await.unwrap(), TcpListener::bind("127.0.0.1:0").await.unwrap())
        });
        let remote_address = format!("http://{}", remote.local_addr().unwrap());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let workspace = startup_fixture_at(cx, rt.handle(), &remote_address);
        workspace
            .update(cx, |ws, _, _| {
                ws.msg_tx = tx;
                ws.local_server = format!("http://{}", local.local_addr().unwrap());
                ws.falls_back = true;
                ws.start_attach(RetryTarget::Original(Opening::Restore("remembered".into())));
            })
            .unwrap();
        let failed = rt.block_on(async {
            let mut peer = accept_test_peer(&remote, false).await;
            let req = request(&mut peer, "session.bootstrap").await;
            respond(&mut peer, req, json!({"attach_all":{"sessions":[]}})).await;
            let req = request(&mut peer, "session.create").await;
            assert_eq!(req["payload"]["label"], "main");
            match reply {
                CreateReply::Lost { .. } => drop(peer),
                other => {
                    let request_to_refuse = if matches!(other, CreateReply::Confirmed) {
                        respond(&mut peer, req, json!({"session_id":"created"})).await;
                        let attach = request(&mut peer, "session.attach").await;
                        assert_eq!(attach["payload"]["session_id"], "created");
                        attach
                    } else {
                        req
                    };
                    peer.send(Message::text(
                        json!({"type":"response", "id":request_to_refuse["id"],
                            "error":{"code":"busy", "message":"fixture refusal"}})
                        .to_string(),
                    ))
                    .await
                    .unwrap();
                }
            }
            tokio::time::timeout(Duration::from_secs(4), rx.recv()).await.unwrap().unwrap()
        });
        workspace.update(cx, |ws, _, cx| ws.on_msg(failed, cx)).unwrap();
        let local_created = rt.block_on(async {
            let ((), local_created) = tokio::join!(
                async {
                    if let CreateReply::Lost { resumed } = reply {
                        let mut peer = accept_test_peer(&remote, resumed).await;
                        if resumed {
                            let read = request(&mut peer, "session.list").await;
                            respond(&mut peer, read, json!({"sessions":[{"session_id":"possible"}]})).await;
                        }
                        let closed = tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap();
                        assert!(matches!(closed, Some(Ok(Message::Close(_)))));
                    }
                },
                async {
                    let Ok(mut peer) =
                        tokio::time::timeout(Duration::from_millis(400), accept_test_peer(&local, false)).await
                    else {
                        return false;
                    };
                    let req = request(&mut peer, "session.bootstrap").await;
                    respond(&mut peer, req, json!({"attach_all":{"sessions":[]}})).await;
                    request(&mut peer, "session.create").await;
                    true
                }
            );
            local_created
        });
        assert_eq!(
            local_created,
            matches!(reply, CreateReply::Refused),
            "fallback may create only after a definite refusal"
        );
        if matches!(reply, CreateReply::Refused) {
            return;
        }
        workspace
            .update(cx, |ws, window, cx| {
                assert_eq!(ws.endpoint(), remote_address);
                assert!(ws.switches.host.is_none());
                let ui = ws.startup_failure().unwrap();
                if matches!(reply, CreateReply::Confirmed) {
                    assert!(ui.detail.contains("Rex created the session."));
                    assert_eq!(ws.claim_startup_retry(), Some(RetryTarget::CreatedSession("created".into())));
                    return;
                }
                assert!(ui.title.ends_with(" did not confirm the new session."));
                assert_eq!(ui.chip, "Not confirmed");
                assert!(ui.detail.starts_with("It may have been created."));
                assert_eq!(ui.actions, [Action::ChangeHost, Action::EditHost]);
                ws.startup_failure_action(Action::ChangeHost, window, cx);
                assert!(matches!(
                    ws.palette.as_ref().unwrap().mode,
                    crate::palette::Mode::Hosts(crate::host_picker::HostVerb::Switch)
                ));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn unsuccessful_restore_fallback_keeps_original_failure_and_host() {
    with_test_workspace(
        module_path!(),
        "unsuccessful_restore_fallback_keeps_original_failure_and_host",
        |workspace, cx| {
            let rt = workspace.read(cx).unwrap().rt.clone();
            let workspace = startup_fixture_at(cx, &rt, "https://remote.invalid");
            let notified = std::rc::Rc::new(std::cell::Cell::new(false));
            let observed = notified.clone();
            let entity = workspace.entity(cx).unwrap();
            let observer = cx.observe(&entity, move |_, _| observed.set(true));
            workspace
                .update(cx, |ws, _, cx| {
                    ws.local_server = std::env::var("HOME").unwrap() + "/absent.sock";
                    ws.falls_back = true;
                    let err = io::Error::from(io::ErrorKind::ConnectionRefused).into();
                    ws.on_initial_failure(StartupFailure::classify(&err, Phase::Connect, original()));
                    assert!(ws.startup_failure().is_none());
                    let seq = ws.switches.restore_fallback.as_ref().unwrap().seq;
                    assert_eq!(ws.switches.host.as_ref().unwrap().address, ws.local_server);
                    ws.on_msg(
                        Msg::HostSwitchFailed {
                            attach_outcome: None,
                            seq,
                            canonical: ws.local_server.clone(),
                            host_name: "This Computer".into(),
                            error: session::HostSwitchError::Connect(ProbeError::TimedOut),
                        },
                        cx,
                    );
                    let ui = ws.startup_failure().unwrap();
                    assert_eq!(ui.title, "Could not connect to remote.invalid.");
                    assert!(ui.detail.contains("The connection was refused."));
                    assert!(ui.detail.contains("This Computer could not connect either."));
                    assert!(!ui.detail.contains("timed out"));
                    assert!(ws.switches.restore_fallback.is_none());
                })
                .unwrap();
            cx.defer(move |_| {
                assert!(notified.get(), "a failed fallback must schedule a redraw");
                drop(observer);
            });
        },
    );
}

#[::core::prelude::v1::test]
fn successful_restore_fallback_opens_this_computer_instead_of_the_panel() {
    with_test_workspace(
        module_path!(),
        "successful_restore_fallback_opens_this_computer_instead_of_the_panel",
        |workspace, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, events, _peer) = rt.block_on(async {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let (control, peer) = tokio::join!(Control::connect(&endpoint), accept_test_peer(&listener, false));
                let (ctl, events) = control.unwrap();
                (ctl, events, peer)
            });
            let runtime = workspace.read(cx).unwrap().rt.clone();
            let workspace = startup_fixture_at(cx, &runtime, "https://remote.invalid");
            workspace
                .update(cx, |ws, _, cx| {
                    ws.local_server = std::env::var("HOME").unwrap() + "/absent.sock";
                    ws.falls_back = true;
                    let err = io::Error::from(io::ErrorKind::ConnectionRefused).into();
                    ws.on_initial_failure(StartupFailure::classify(&err, Phase::Connect, original()));
                    let seq = ws.switches.restore_fallback.as_ref().unwrap().seq;
                    let attached = session::AttachedHost {
                        server: ws.local_server.clone(),
                        instance_id: None,
                        connection: ctl.connection(),
                        ctl,
                        events,
                        session_id: "local-session".into(),
                        view: json!({}),
                        sessions: Vec::new(),
                        seq: 0,
                    };
                    ws.on_msg(
                        Msg::HostSwitchReady {
                            folder_notice: None,
                            attach_outcome: None,
                            seq,
                            host_name: "This Computer".into(),
                            attached,
                            list_at: Instant::now(),
                        },
                        cx,
                    );
                })
                .unwrap();
            cx.defer(move |cx| {
                let ws = workspace.read(cx).unwrap();
                assert_eq!(ws.shown_id(), "local-session");
                assert_eq!(ws.endpoint(), ws.local_server);
                assert!(matches!(ws.status(), Link::Up));
                assert!(ws.startup_failure().is_none());
            });
        },
    );
}

#[::core::prelude::v1::test]
fn choosing_a_host_during_the_restore_fallback_shows_the_original_failure() {
    with_test_workspace(
        module_path!(),
        "choosing_a_host_during_the_restore_fallback_shows_the_original_failure",
        |template, cx| {
            let rt = template.read(cx).unwrap().rt.clone();
            let err = io::Error::from(io::ErrorKind::ConnectionRefused).into();
            let failure = StartupFailure::classify(&err, Phase::Connect, original());
            for falls_back in [false, true] {
                let workspace = startup_fixture_at(cx, &rt, "https://remote.invalid");
                workspace
                    .update(cx, |ws, window, _| {
                        ws.local_server = std::env::var("HOME").unwrap() + "/absent.sock";
                        ws.falls_back = falls_back;
                        ws.on_initial_failure(failure.clone());
                        if falls_back {
                            assert_eq!(ws.status(), &Link::Connecting, "the fallback is still preflighting");
                            assert_eq!(ws.switches.host.as_ref().unwrap().address, ws.local_server);
                        } else {
                            assert_eq!(ws.status(), &Link::StartupFailed(failure.clone()));
                        }
                        let navigation = ws.choose_switch_target();
                        assert_eq!(ws.status(), &Link::StartupFailed(failure.clone()), "falls_back={falls_back}");
                        assert!(ws.switches.restore_fallback.is_none() && ws.switches.host.is_none());
                        assert_eq!(ws.endpoint(), "https://remote.invalid");
                        assert_eq!(ws.choose_switch_target(), navigation + 1);
                        assert_eq!(ws.status(), &Link::StartupFailed(failure.clone()), "only the fallback's failure");
                        assert_eq!(ws.claim_startup_retry(), Some(original()));
                        assert_eq!(ws.status(), &Link::Connecting);
                        ws.on_initial_failure(failure.clone());
                        assert_eq!(ws.status(), &Link::StartupFailed(failure.clone()), "no second fallback");
                        window.remove_window();
                    })
                    .unwrap();
            }
        },
    );
}
