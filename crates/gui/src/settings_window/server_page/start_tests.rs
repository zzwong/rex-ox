use std::os::unix::fs::PermissionsExt;

use gpui_kit::{TestApp, TestAppWindow, WindowOptions};

use super::*;
use crate::{
    server_start::Unavailable, settings::Settings, workspace::tests::with_test_clipboard_workspace_configured,
};

const FAKE_REX: &str = r#"#!/bin/sh
dir=$(dirname "$0")
case "$*" in
  *"version --json"*) exec cat "$dir/version.json" ;;
  *"server start"*) echo "$*" >> "$dir/launches.log"; exit 0 ;;
esac
exit 64
"#;

fn open(app: &mut TestApp, socket: &str) -> TestAppWindow<SettingsWindow> {
    app.open_window_with_options(WindowOptions::default(), |window, cx| {
        SettingsWindow::new(
            Page::Section(Section::Server),
            false,
            Settings::default(),
            Some(socket.to_owned()),
            socket.to_owned(),
            Default::default(),
            crate::diagnostics::local(socket, false, false),
            None,
            window,
            cx,
        )
    })
}

fn wait_for(app: &mut TestApp, window: &mut TestAppWindow<SettingsWindow>, done: impl Fn(&SettingsWindow) -> bool) {
    for _ in 0..200 {
        app.run_until_parked();
        if window.read(|sw, _| done(sw)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out: {:?}", window.read(|sw, _| sw.server_state.start.clone()));
}

/// This Computer's socket lives in the test's own folder, and a fake `rex`
/// that reports 1.0.1 comes first on `PATH`. The real socket is never used.
fn with_fake_rex(child: &mut std::process::Command, home: &std::path::Path) {
    let run = home.join("run");
    let fake = home.join("fake");
    std::fs::create_dir_all(&fake).unwrap();
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(fake.join("rex"), FAKE_REX).unwrap();
    std::fs::set_permissions(fake.join("rex"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(fake.join("version.json"), r#"{"rex_version": "1.0.1", "api_revision": 31}"#).unwrap();
    let path = std::env::join_paths(
        std::iter::once(fake).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap();
    child.env("REX_RUNTIME_DIR", &run).env("PATH", path).env_remove("FLATPAK_ID");
}

#[::core::prelude::v1::test]
fn a_start_that_finishes_during_a_status_check_makes_its_offer_stale() {
    with_test_clipboard_workspace_configured(
        module_path!(),
        "a_start_that_finishes_during_a_status_check_makes_its_offer_stale",
        with_fake_rex,
        |_, app| {
            let socket = server::local_socket();
            let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap();
            let mut window = open(app, &socket);
            window.update(|sw, _, cx| {
                sw.refresh_server_status(cx);
                assert_eq!(sw.server_state.busy, Some(CHECKING_SERVER_STATUS));
                // A start in another window finishes while this check runs.
                drop(server_start::Flight::begin(server_start::Flight::finished()).unwrap());
            });
            wait_for(app, &mut window, |sw| matches!(sw.server_state.start, StartOffer::Ready { .. }));
            window.update(|sw, window, cx| {
                sw.open_server_confirm(ServerAction::Start, window, cx);
                assert_eq!(sw.modal, None);
                assert_eq!(sw.server_state.start, StartOffer::Unavailable(Unavailable::Stale));
                sw.refresh_server_status(cx);
            });
            wait_for(app, &mut window, |sw| matches!(sw.server_state.start, StartOffer::Ready { .. }));
            window.update(|sw, window, cx| {
                sw.open_server_confirm(ServerAction::Start, window, cx);
                assert_eq!(sw.modal, Some(Modal::ConfirmServer(ServerAction::Start)), "a check after it is current");
            });
            assert!(!home.join("fake/launches.log").exists());
        },
    );
}

#[::core::prelude::v1::test]
fn one_confirmed_start_runs_one_launcher_and_an_unanswered_start_offers_only_refresh() {
    with_test_clipboard_workspace_configured(
        module_path!(),
        "one_confirmed_start_runs_one_launcher_and_an_unanswered_start_offers_only_refresh",
        with_fake_rex,
        |_, app| {
            let socket = server::local_socket();
            let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap();
            assert_eq!(socket, home.join("run/server.sock").to_str().unwrap());
            let log = home.join("fake/launches.log");
            let mut window = open(app, &socket);
            let mut other = open(app, &socket);
            for window in [&mut window, &mut other] {
                window.update(|sw, _, cx| sw.refresh_server_status(cx));
                wait_for(app, window, |sw| matches!(sw.server_state.start, StartOffer::Ready { .. }));
            }

            window.update(|sw, window, cx| {
                sw.open_server_confirm(ServerAction::Start, window, cx);
                assert_eq!(sw.modal, Some(Modal::ConfirmServer(ServerAction::Start)));
                sw.commit_server_action(ServerAction::Start, cx);
                assert_eq!(sw.server_state.start, StartOffer::Launching);
                // A second confirmation, a repeated button action and a Refresh during the flight do nothing.
                sw.commit_server_action(ServerAction::Start, cx);
                sw.open_server_confirm(ServerAction::Start, window, cx);
                assert_eq!(sw.modal, None);
                sw.refresh_server_status(cx);
                assert_eq!(sw.server_state.busy, Some(STARTING_SERVER));
            });
            // Another window can't start while this one is in flight.
            other.update(|sw, window, cx| {
                sw.open_server_confirm(ServerAction::Start, window, cx);
                assert_eq!(sw.modal, None);
            });
            wait_for(app, &mut window, |sw| sw.server_state.start == StartOffer::Confirming);
            wait_for(app, &mut window, |sw| sw.server_state.start == StartOffer::Failed);
            window.read(|sw, _| {
                assert_eq!(sw.server_state.busy, None, "Refresh is available");
                assert_eq!(sw.server_state.last_error, Some(Failure::Unconfirmed.message()));
            });
            assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
            assert!(std::fs::symlink_metadata(&socket).is_err(), "the placeholder was removed");

            // The other window's offer predates the finished start, so it needs Refresh too.
            other.update(|sw, window, cx| {
                sw.open_server_confirm(ServerAction::Start, window, cx);
                assert_eq!(sw.modal, None);
                assert_eq!(sw.server_state.start, StartOffer::Unavailable(Unavailable::Stale));
                sw.commit_server_action(ServerAction::Start, cx);
                let theme = sw.theme.clone();
                let _ = sw.render_server_page(&theme, cx);
            });
            app.run_until_parked();
            assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);

            // Start stays unavailable until Refresh finds no listener again.
            window.update(|sw, window, cx| {
                sw.open_server_confirm(ServerAction::Start, window, cx);
                sw.commit_server_action(ServerAction::Start, cx);
                assert_eq!(sw.modal, None);
                sw.refresh_server_status(cx);
            });
            wait_for(app, &mut window, |sw| matches!(sw.server_state.start, StartOffer::Ready { .. }));
            assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1, "Refresh never starts");

            // Something appearing at the path after the check refuses at the click.
            std::fs::write(&socket, "sentinel").unwrap();
            window.update(|sw, _, cx| sw.commit_server_action(ServerAction::Start, cx));
            wait_for(app, &mut window, |sw| sw.server_state.start == StartOffer::Failed);
            window.read(|sw, _| assert_eq!(sw.server_state.last_error, Some(Failure::Occupied.message())));
            assert_eq!(std::fs::read(&socket).unwrap(), b"sentinel");
            assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
            window.update(|sw, _, cx| sw.refresh_server_status(cx));
            wait_for(app, &mut window, |sw| sw.server_state.start == StartOffer::Unavailable(Unavailable::Occupied));
        },
    );
}

/// Stands in for ssh: answers the Start Server check with `answer` from
/// its folder and fails like ssh for anything else, such as a forward.
const FAKE_SSH: &str = r#"#!/bin/sh
dir=$(dirname "$0")
for last; do :; done
case "$last" in
  *version_exit*) echo "$last" >> "$dir/checks.log"; exec cat "$dir/answer" ;;
esac
echo 'ssh: connect to host build-01.example.invalid port 22: Connection refused' >&2
exit 255
"#;

fn ssh_answer(launcher_mode: &str) -> String {
    format!(
        "rex-start-check\nos=Linux\nuid=1001\nnow=1796900000\nruntime=/run/user/1001\n\
         runtime_dir=directory/1001/700/42/1/2\nfolder=absent\nsocket=absent\nlistener=no\n\
         launcher=/home/lab-alpha/.local/bin/rex\nlauncher_file=regular file/1001/{launcher_mode}/42/3/4\n\
         kill_user_processes=no\nversion_exit=0\nversion\n\
         {{\"rex_version\": \"1.0.1\", \"platform\": \"linux_amd64\", \"api_revision\": 31}}"
    )
}

#[::core::prelude::v1::test]
fn an_ssh_host_without_a_socket_offers_start_only_after_no_server() {
    with_test_clipboard_workspace_configured(
        module_path!(),
        "an_ssh_host_without_a_socket_offers_start_only_after_no_server",
        |child, home| {
            let fake = home.join("fake");
            std::fs::create_dir_all(&fake).unwrap();
            std::fs::write(fake.join("ssh"), FAKE_SSH).unwrap();
            std::fs::set_permissions(fake.join("ssh"), std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(fake.join("answer"), ssh_answer("755")).unwrap();
            child.env("REX_SSH_COMMAND", fake.join("ssh"));
        },
        |_, app| {
            let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap();
            let host = "ssh://lab-alpha@build-01.example.invalid";
            let mut window = open(app, host);
            wait_for(app, &mut window, |sw| sw.server_state.busy.is_none());
            let failure = |reason| ServerLiveLoad::Unavailable { reason, message: String::new() };
            window.update(|sw, _, cx| {
                sw.local_server = "/var/tmp/lab-alpha/local.sock".into();
                for reason in [ServerCheckFailure::Unverified, ServerCheckFailure::TimedOut] {
                    sw.server_state.load = failure(reason);
                    sw.offer_server_start(server_start::Flight::finished(), cx);
                    assert_eq!(sw.server_state.start, StartOffer::DEFAULT, "{reason:?}");
                }
                sw.server_state.load = failure(ServerCheckFailure::NoServer);
                sw.offer_server_start(server_start::Flight::finished(), cx);
                assert_eq!(sw.server_state.start, StartOffer::Unavailable(Unavailable::CheckingHost));
            });
            wait_for(app, &mut window, |sw| matches!(sw.server_state.start, StartOffer::Ready { .. }));
            window.update(|sw, window, cx| {
                let StartOffer::Ready { plan: Plan::Ssh(checked), .. } = &sw.server_state.start else {
                    panic!("{:?}", sw.server_state.start)
                };
                assert_eq!(checked.host, "build-01.example.invalid");
                assert_eq!(checked.socket, "/run/user/1001/rex/server.sock");
                assert_eq!(checked.build, "1.0.1");
                // Start opens its confirmation even though the endpoint isn't a Unix socket.
                sw.open_server_confirm(ServerAction::Start, window, cx);
                assert_eq!(sw.modal, Some(Modal::ConfirmServer(ServerAction::Start)));
                sw.modal = None;
                let theme = sw.theme.clone();
                let _ = sw.render_server_page(&theme, cx);
            });
            assert_eq!(std::fs::read_to_string(home.join("fake/checks.log")).unwrap().lines().count(), 1);

            // A launcher others can write to keeps the button disabled with the reason.
            std::fs::write(home.join("fake/answer"), ssh_answer("757")).unwrap();
            window.update(|sw, _, cx| sw.offer_server_start(server_start::Flight::finished(), cx));
            wait_for(app, &mut window, |sw| {
                sw.server_state.start
                    == StartOffer::Unavailable(Unavailable::UntrustedLauncher(server_start::Untrusted::Writable))
            });

            // An address that names a socket never offers Start.
            window.update(|sw, window, cx| {
                sw.server.local_endpoint = format!("{host}/run/user/1001/rex/server.sock");
                sw.server_state.load = failure(ServerCheckFailure::NoServer);
                sw.offer_server_start(server_start::Flight::finished(), cx);
                assert_eq!(sw.server_state.start, StartOffer::Unavailable(Unavailable::NotThisComputer));
                sw.open_server_confirm(ServerAction::Start, window, cx);
                assert_eq!(sw.modal, None);
                let theme = sw.theme.clone();
                let _ = sw.render_server_page(&theme, cx);
            });
            app.run_until_parked();
            assert_eq!(std::fs::read_to_string(home.join("fake/checks.log")).unwrap().lines().count(), 2);

            // A server that answers but isn't confirmed as the one started says so.
            window.update(|sw, _, cx| {
                let endpoint = sw.server.local_endpoint.clone();
                let seq = sw.server_state.op_seq;
                let info = LiveRead {
                    info: ServerLiveInfo {
                        status: rex_core::session::ServerStatus::parse(&json!({"started_at": "2026-12-10T10:53:19Z"})),
                        version: None,
                        negotiated_revision: Some(31),
                        whoami: None,
                        installed: None,
                        pairing: None,
                    },
                    pairing_policy: None,
                };
                sw.finish_server_start(&endpoint, seq, Ok((info, Answered::Other)), cx);
                assert_eq!(sw.server_state.last_error.as_deref(), Some(OTHER_SERVER));
            });
            app.run_until_parked();
        },
    );
}

#[::core::prelude::v1::test]
fn non_default_or_answering_endpoints_never_offer_start() {
    with_test_clipboard_workspace_configured(
        module_path!(),
        "non_default_or_answering_endpoints_never_offer_start",
        |child, home| {
            let run = home.join("run");
            std::fs::create_dir(&run).unwrap();
            std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
            child.env("REX_RUNTIME_DIR", &run);
        },
        |_, app| {
            let socket = server::local_socket();
            let mut window = open(app, &socket);
            let failure = |reason| ServerLiveLoad::Unavailable { reason, message: String::new() };
            window.update(|sw, _, cx| {
                for reason in [
                    ServerCheckFailure::AccessDenied,
                    ServerCheckFailure::TimedOut,
                    ServerCheckFailure::Incompatible(Some(19)),
                    ServerCheckFailure::Unverified,
                ] {
                    sw.server_state.load = failure(reason);
                    sw.offer_server_start(server_start::Flight::finished(), cx);
                    assert_eq!(sw.server_state.start, StartOffer::DEFAULT, "{reason:?}");
                }
                for endpoint in ["unix:///var/tmp/lab-alpha/custom.sock", "https://build-01.example.invalid"] {
                    sw.server.local_endpoint = endpoint.into();
                    sw.server_state.load = failure(ServerCheckFailure::NoListener);
                    sw.offer_server_start(server_start::Flight::finished(), cx);
                    assert_eq!(
                        sw.server_state.start,
                        StartOffer::Unavailable(Unavailable::NotThisComputer),
                        "{endpoint}"
                    );
                }
                sw.server.local_endpoint = socket.clone();
                sw.local_server = "/var/tmp/lab-alpha/custom.sock".into();
                sw.offer_server_start(server_start::Flight::finished(), cx);
                assert_eq!(sw.server_state.start, StartOffer::Unavailable(Unavailable::NotThisComputer));
                let theme = sw.theme.clone();
                let _ = sw.render_server_page(&theme, cx);
            });
            app.run_until_parked();
        },
    );
}
