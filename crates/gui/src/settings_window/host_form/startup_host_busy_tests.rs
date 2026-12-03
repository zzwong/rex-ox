use std::{
    fs,
    io::ErrorKind,
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use gpui_kit::{TestApp, WindowHandle};

use super::super::{KeyReview, Modal, Section, open_window};
use super::{HostTest, SettingsWindow};
use crate::{
    settings::Settings,
    tailnet::{TEST_LIST, TailnetList, TailnetUnavailable},
    workspace::tests::with_test_clipboard_workspace_configured,
};

const ADDRESS: &str = "ssh://fixture.invalid";
const BUSY: &str = "A host test is still running. Try Review Host Key again when it finishes.";
const KNOWN_HOSTS: &[u8] = b"# No trusted host keys\n";
const FINGERPRINT: &str = "SHA256:bbXpuKG6zhzdmnxq256TlqzFBzRl2f6OOg722cYNbU8";
const KEY_LINE: &str =
    "fixture.invalid ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINdamAGCsQq31Uv+08lkBzoO4XLz2qYjJa8CGmj3B1Ea";

fn configure_unknown_key_fixture(child: &mut Command, home: &Path) {
    let bin = home.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(home.join("known_hosts"), KNOWN_HOSTS).unwrap();
    fs::write(home.join("keyscans"), b"").unwrap();
    // Keep the real scan/review path but give it no network or access to live SSH configuration.
    for (tool, script) in [
        (
            "ssh",
            format!(
                r#"#!/bin/sh
case " $* " in
    *" -- fixture.invalid "*) ;;
    *) exit 2 ;;
esac
if [ "$1" = -G ]; then
    known_hosts="$HOME/known_hosts"
    case " $* " in
        *" UserKnownHostsFile=none "*) known_hosts=none ;;
    esac
    printf 'hostname fixture.invalid\nport 22\nuserknownhostsfile %s\n' "$known_hosts"
    exit 0
fi
printf '%s\n' 'debug1: Server host key: ssh-ed25519 {FINGERPRINT}' \
    'No ED25519 host key is known for fixture.invalid and you have requested strict checking.' \
    'Host key verification failed.' >&2
exit 255
"#
            ),
        ),
        (
            "ssh-keyscan",
            format!(
                r#"#!/bin/sh
[ "$*" = '-T 5 -p 22 -- fixture.invalid' ] || exit 2
printf 'scan\n' >> "$HOME/keyscans"
printf '%s\n' '{KEY_LINE}'
"#
            ),
        ),
        (
            "ssh-keygen",
            format!(
                r#"#!/bin/sh
IFS= read -r key && [ "$key" = '{KEY_LINE}' ] || exit 2
printf '%s\n' '256 {FINGERPRINT} fixture.invalid (ED25519)'
"#
            ),
        ),
    ] {
        let path = bin.join(tool);
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    child.env("PATH", &bin).env("REX_SSH_COMMAND", bin.join("ssh"));
}

fn poll<T>(failure: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(result) = check() {
            return result;
        }
        assert!(Instant::now() < deadline, "{failure}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn with_held_host_test(name: &str, test: impl FnOnce(WindowHandle<SettingsWindow>, &str, TcpStream, &mut TestApp)) {
    with_test_clipboard_workspace_configured(module_path!(), name, configure_unknown_key_fixture, |_, app| {
        TEST_LIST.set(Some(TailnetList::Unavailable(TailnetUnavailable::NoPeers)));
        let local = format!("{}/missing.sock", std::env::var("HOME").unwrap());
        let report = crate::diagnostics::local(&local, false, false);
        let settings = app.update(|cx| {
            open_window(Section::RemoteHosts, Default::default(), Some(local.clone()), local, report, cx).unwrap()
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        app.update(|cx| {
            settings.update(cx, |sw, window, cx| sw.open_startup_host(None, &endpoint, false, window, cx)).unwrap()
        })
        .unwrap();
        app.update(|cx| settings.update(cx, |sw, _, cx| sw.test_host(cx)).unwrap());
        // Hold the accepted connection without completing the handshake until the caller is ready.
        let connection = poll("Test did not connect to the loopback fixture", || match listener.accept() {
            Ok((stream, _)) => Some(stream),
            Err(error) if error.kind() == ErrorKind::WouldBlock => None,
            Err(error) => panic!("accepting the Test connection: {error}"),
        });
        app.update(|cx| {
            settings
                .update(cx, |sw, _, cx| {
                    assert!(sw.host_test_busy);
                    assert!(matches!(sw.host_test, HostTest::Testing));
                    sw.close_modal(cx);
                })
                .unwrap();
        });
        test(settings, &endpoint, connection, app);
    });
}

fn finish_held_host_test(settings: WindowHandle<SettingsWindow>, connection: TcpStream, app: &mut TestApp) {
    drop(connection);
    poll("the loopback Test did not finish", || {
        app.run_until_parked();
        app.update(|cx| settings.update(cx, |sw, _, _| (!sw.host_test_busy).then_some(())).unwrap())
    });
}

fn retry_host_key_review(settings: WindowHandle<SettingsWindow>, app: &mut TestApp) {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let keyscans = home.join("keyscans");
    let known_hosts = home.join("known_hosts");
    assert!(fs::read(&keyscans).unwrap().is_empty(), "a scan started before the retry");

    let generation = app.update(|cx| {
        settings
            .update(cx, |sw, window, cx| {
                assert!(sw.modal.is_none());
                sw.open_startup_host(None, ADDRESS, true, window, cx).unwrap();
                assert!(matches!(sw.modal, Some(Modal::Host { editing: None })));
                assert_eq!(sw.host_address_input.read(cx).value().as_ref(), ADDRESS);
                assert!(matches!(sw.key_review, KeyReview::Reading));
                sw.host_probe_generation
            })
            .unwrap()
    });
    poll("the retried Review Host Key did not finish", || {
        app.run_until_parked();
        app.update(|cx| {
            settings
                .update(cx, |sw, _, cx| match &sw.key_review {
                    KeyReview::Reading => None,
                    KeyReview::Ready(probe, keys) => {
                        assert_eq!(probe.generation, generation);
                        assert_eq!(probe.address, ADDRESS);
                        assert_eq!(keys.known_hosts, known_hosts);
                        let [key] = keys.keys.as_slice() else { panic!("expected exactly one fingerprint") };
                        assert_eq!(key.fingerprint, FINGERPRINT);
                        assert_eq!(key.kind, "ED25519");
                        sw.cancel_host_key_review(generation, cx);
                        assert!(matches!(sw.key_review, KeyReview::Idle));
                        sw.close_modal(cx);
                        Some(())
                    }
                    KeyReview::Failed(message) => panic!("Review Host Key failed: {message}"),
                    _ => panic!("Review Host Key stopped before the fingerprint was ready"),
                })
                .unwrap()
        })
    });
    assert_eq!(fs::read(keyscans).unwrap(), b"scan\n", "expected exactly one key scan");
    assert_eq!(fs::read(known_hosts).unwrap(), KNOWN_HOSTS, "Cancel must not write known_hosts");
}

#[::core::prelude::v1::test]
fn busy_startup_review_does_not_open_a_sheet_or_start_a_scan() {
    with_held_host_test("busy_startup_review_does_not_open_a_sheet_or_start_a_scan", |settings, _, connection, app| {
        let generation = app.update(|cx| {
            settings
                .update(cx, |sw, window, cx| {
                    let generation = sw.host_probe_generation;
                    assert_eq!(sw.open_startup_host(None, ADDRESS, true, window, cx), Err(BUSY));
                    assert!(sw.modal.is_none());
                    assert!(sw.host_test_busy);
                    assert!(matches!(sw.key_review, KeyReview::Idle));
                    assert_eq!(sw.host_probe_generation, generation);
                    generation
                })
                .unwrap()
        });
        finish_held_host_test(settings, connection, app);
        app.update(|cx| {
            settings
                .update(cx, |sw, _, _| {
                    assert!(sw.modal.is_none(), "a sheet opened without a click");
                    assert!(matches!(sw.key_review, KeyReview::Idle));
                    assert_eq!(sw.host_probe_generation, generation, "a review started without a click");
                })
                .unwrap();
        });
        retry_host_key_review(settings, app);
    });
}

#[::core::prelude::v1::test]
fn busy_startup_review_preserves_the_draft_and_does_not_queue_a_scan() {
    with_held_host_test(
        "busy_startup_review_preserves_the_draft_and_does_not_queue_a_scan",
        |settings, _, connection, app| {
            app.update(|cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        // Startup Edit Host must still be allowed to open the form.
                        sw.open_startup_host(None, ADDRESS, false, window, cx).unwrap();
                        sw.host_name_input.update(cx, |input, cx| input.set_value("Unsaved name", window, cx));
                    })
                    .unwrap();
            });
            let generation = app.update(|cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        let generation = sw.host_probe_generation;
                        assert_eq!(sw.open_startup_host(None, ADDRESS, true, window, cx), Err(BUSY));
                        assert!(sw.host_test_busy);
                        assert!(matches!(sw.modal, Some(Modal::Host { editing: None })));
                        assert_eq!(sw.host_name_input.read(cx).value().as_ref(), "Unsaved name");
                        assert_eq!(sw.host_address_input.read(cx).value().as_ref(), ADDRESS);
                        assert!(matches!(sw.key_review, KeyReview::Idle));
                        assert_eq!(sw.host_probe_generation, generation);
                        generation
                    })
                    .unwrap()
            });
            finish_held_host_test(settings, connection, app);
            app.update(|cx| {
                settings
                    .update(cx, |sw, _, cx| {
                        assert!(matches!(sw.host_test, HostTest::Idle), "the old result reached the new draft");
                        assert!(matches!(sw.key_review, KeyReview::Idle));
                        assert_eq!(sw.host_probe_generation, generation, "a review started without a click");
                        assert_eq!(sw.host_name_input.read(cx).value().as_ref(), "Unsaved name");
                        sw.close_modal(cx);
                    })
                    .unwrap();
            });
            retry_host_key_review(settings, app);
            assert!(Settings::load().remote_hosts.is_empty());
        },
    );
}

#[::core::prelude::v1::test]
fn stale_test_does_not_update_a_reopened_sheet_for_the_same_address() {
    with_held_host_test(
        "stale_test_does_not_update_a_reopened_sheet_for_the_same_address",
        |settings, endpoint, connection, app| {
            app.update(|cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        sw.open_startup_host(None, endpoint, false, window, cx).unwrap();
                        assert!(sw.host_test_busy);
                        assert_eq!(sw.host_address_input.read(cx).value().as_ref(), endpoint);
                    })
                    .unwrap();
            });
            finish_held_host_test(settings, connection, app);
            app.update(|cx| {
                settings
                    .update(cx, |sw, _, cx| {
                        assert!(matches!(sw.modal, Some(Modal::Host { editing: None })));
                        assert_eq!(sw.host_address_input.read(cx).value().as_ref(), endpoint);
                        assert!(matches!(sw.host_test, HostTest::Idle), "the old result reached the reopened sheet");
                        assert!(matches!(sw.key_review, KeyReview::Idle));
                        sw.close_modal(cx);
                    })
                    .unwrap();
            });
        },
    );
}
