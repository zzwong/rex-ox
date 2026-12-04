use std::{process::Output, time::Duration};

use futures_util::StreamExt;
use serde_json::json;
use tokio::process::Command;
use tokio_tungstenite::tungstenite::Message;

#[path = "../src/app/test_peer.rs"]
mod test_peer;
use test_peer::Peer;

fn cli(endpoint: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rex-tui"));
    cmd.args(["-S", endpoint]).env_remove("REX_OX_API_REVISION").kill_on_drop(true);
    cmd
}

async fn check_launch(args: &[&str]) {
    let (listener, endpoint) = Peer::listen().await;
    let mut cmd = cli(&endpoint);
    cmd.args(args);
    let (exit, _peer) = tokio::join!(cmd.output(), async {
        let mut peer = Peer::accept(&listener, 27, false).await;
        if args.is_empty() {
            let request = peer.next().await;
            assert_eq!(request["method"], "session.list");
            peer.answer(&request, json!({"sessions":[]})).await;
        }
        assert_eq!(peer.next().await["method"], "session.create");
        assert_eq!(peer.next().await["method"], "session.list");
        // Keep both replies pending while the actual CLI shuts down its runtime.
        peer
    });
    let exit = exit.unwrap();
    assert!(!exit.status.success());
    assert!(String::from_utf8_lossy(&exit.stderr).contains("Session not confirmed"));
}

#[tokio::test]
async fn an_exiting_client_dispatches_its_create_reconciliation() {
    tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(check_launch(&[]), check_launch(&["probe"]), check_launch(&["create", "work"]));
    })
    .await
    .unwrap();
}

async fn exchange(args: &[&str], revision: u64, serve: impl AsyncFnOnce(&mut Peer)) -> Output {
    let (listener, endpoint) = Peer::listen().await;
    let mut command = cli(&endpoint);
    // Exercise CLI diagnostics even when anyhow backtraces are enabled.
    command.env("RUST_LIB_BACKTRACE", "1");
    let (output, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(command.args(args).output(), async {
            let mut peer = Peer::accept(&listener, revision, false).await;
            serve(&mut peer).await;
            while let Some(Ok(message)) = peer.0.next().await {
                assert!(!matches!(message, Message::Text(_)), "unexpected request: {message}");
            }
        })
    })
    .await
    .unwrap();
    output.unwrap()
}

fn assert_failure(output: &Output, code: i32, message: &str) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains(message), "{output:?}");
}

#[tokio::test]
async fn help_and_usage_errors_do_not_connect() {
    let (listener, endpoint) = Peer::listen().await;
    for args in [["--help"].as_slice(), &["ls", "--help"], &["create", "--help"]] {
        let output = cli(&endpoint).args(args).output().await.unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty());
        let help = String::from_utf8(output.stdout).unwrap();
        for command in ["attach SESSION", "create NAME", "ls [--json]"] {
            assert!(help.contains(command), "{help}");
        }
    }
    for (args, message) in [
        (["--invalid"].as_slice(), "unknown option"),
        (&["ls", "--invalid"], "unknown option"),
        (&["attach", "work", "--json"], "--json requires ls"),
        (&["ls", "extra"], "too many arguments"),
        (&["attach"], "attach needs a session target"),
        (&["create", ""], "create needs a session name"),
        (&["-S"], "needs a server address"),
    ] {
        let output = cli(&endpoint).args(args).output().await.unwrap();
        assert_failure(&output, 2, message);
    }
    assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err());
}

#[tokio::test]
async fn attach_missing_or_ambiguous_only_reads_the_inventory() {
    for (sessions, message) in [
        (json!([]), "no session matches"),
        (
            json!([{"session_id":"session:A","label":"work"}, {"session_id":"session:B","label":"work"}]),
            "multiple sessions match",
        ),
        (
            json!([{"session_id":"session:Axwork","label":"alpha"}, {"session_id":"session:Bxwork","label":"beta"}]),
            "multiple sessions match",
        ),
        (json!([{"session_id":"session:A","label":"work"}, {"label":"work"}]), "Could not list sessions"),
    ] {
        let output = exchange(&["attach", "work"], 27, async |peer| {
            let list = peer.next().await;
            assert_eq!(list["method"], "session.list");
            peer.answer(&list, json!({"sessions":sessions})).await;
        })
        .await;
        assert_failure(&output, 1, message);
    }
}

async fn assert_open(peer: &mut Peer, id: &str) {
    let attach = peer.next().await;
    assert_eq!(attach["method"], "session.attach");
    assert_eq!(attach["payload"]["session_id"], id);
    peer.answer(&attach, json!({"view":null})).await;
    let ownership = peer.next().await;
    assert_eq!(ownership["method"], "session.own_block");
    assert_eq!(ownership["payload"]["session_id"], id);
    peer.answer(&ownership, json!({})).await;
}

#[tokio::test]
async fn attach_resolves_literal_command_names_and_prefers_full_ids() {
    let sessions = json!({"sessions":[
        {"session_id":"session:ls","label":"other"},
        {"session_id":"session:A","label":"ls"},
        {"session_id":"session:B","label":"session:A"},
        {"session_id":"session:C","label":"--version"}
    ]});
    for (args, expected) in [
        (["attach", "ls"].as_slice(), "session:A"),
        (&["attach", "session:A"], "session:A"),
        (&["attach", "B"], "session:B"),
        (&["attach", "--", "--version"], "session:C"),
        (&["--", "ls"], "session:ls"),
        (&["other"], "session:ls"),
        (&[], "session:ls"),
    ] {
        let output = exchange(args, 27, async |peer| {
            let list = peer.next().await;
            assert_eq!(list["method"], "session.list");
            peer.answer(&list, sessions.clone()).await;
            assert_open(peer, expected).await;
        })
        .await;
        assert_failure(&output, 1, "Could not open the session");
    }
}

#[tokio::test]
async fn create_sends_one_typed_request_and_opens_the_returned_id() {
    for revision in [25, 27] {
        let output = exchange(&["create", "ls"], revision, async |peer| {
            let create = peer.next().await;
            assert_eq!(create["method"], "session.create");
            assert_eq!(create["payload"]["label"], "ls");
            assert!(create["payload"]["initial_windows"].is_array());
            assert_eq!(create["payload"]["idempotency_key"].is_string(), revision == 27);
            peer.answer(&create, json!({"session_id":"session:new"})).await;
            assert_open(peer, "session:new").await;
        })
        .await;
        assert_failure(&output, 1, "Session created, but it couldn't be opened");
    }
}

#[tokio::test]
async fn json_listing_writes_only_ids_and_labels_in_server_order() {
    for (sessions, expected) in [
        (json!([]), json!([])),
        (
            json!([
                {"session_id":"session:B","label":"a \"quoted\" label\nwith snow 雪","endpoint":"http://private.invalid"},
                {"session_id":"session:A","label":"","token":"private-token"}
            ]),
            json!([{"id":"session:B","label":"a \"quoted\" label\nwith snow 雪"},{"id":"session:A","label":""}]),
        ),
    ] {
        let output = exchange(&["ls", "--json"], 27, async |peer| {
            let list = peer.next().await;
            assert_eq!(list["method"], "session.list");
            peer.answer(&list, json!({"sessions":sessions})).await;
        })
        .await;
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty());
        assert_eq!(output.stdout, format!("{expected}\n").as_bytes());
    }
}

#[tokio::test]
async fn json_listing_errors_leave_stdout_empty_and_hide_server_details() {
    let output = exchange(&["ls", "--json"], 27, async |peer| {
        let list = peer.next().await;
        assert_eq!(list["method"], "session.list");
        peer.send(json!({"type":"response","id":list["id"],
            "error":{"code":"refused","message":"failed at http://user:private-token@private.invalid"}}))
            .await;
    })
    .await;
    assert_failure(&output, 1, "Could not list sessions");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "Error: Could not list sessions\n");
}

#[tokio::test]
async fn explicit_and_environment_endpoints_keep_their_launch_precedence() {
    let (listener, endpoint) = Peer::listen().await;
    let unavailable = "/var/tmp/rex-ox-launch-fixture/missing.sock";
    for (explicit, server) in
        [(Some(endpoint.as_str()), Some(unavailable)), (None, Some(endpoint.as_str())), (None, None)]
    {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rex-tui"));
        command.kill_on_drop(true).env("REX_RUNTIME_DIR", "/var/tmp/rex-ox-launch-fixture");
        if let Some(explicit) = explicit {
            command.args(["-S", explicit]);
        }
        if let Some(server) = server {
            command.env("REX_SERVER", server).env("REX_SOCKET", unavailable);
        } else {
            command.env_remove("REX_SERVER").env("REX_SOCKET", &endpoint);
        }
        command.arg("ls");
        let (output, _peer) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(command.output(), async {
                let mut peer = Peer::accept(&listener, 27, false).await;
                let subscribe = peer.next().await;
                assert_eq!(subscribe["method"], "session.attach_all");
                peer.answer(&subscribe, json!({})).await;
                let request = peer.next().await;
                assert_eq!(request["method"], "session.list");
                peer.answer(&request, json!({"sessions":[{"session_id":"explicit-id","label":"Private session"}]}))
                    .await;
                let view = peer.next().await;
                assert_eq!(view["payload"]["session_id"], "explicit-id");
                peer.answer(&view, json!({"windows":[]})).await;
                peer
            })
        })
        .await
        .unwrap();
        let output = output.unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert!(String::from_utf8_lossy(&output.stdout).contains("Private session"));
    }
}

#[tokio::test]
async fn invalid_endpoints_explain_the_format_without_repeating_the_address() {
    for (endpoint, message) in [
        ("https://fixture.invalid/service?token=SYNTHETIC_QUERY", "can't have a path or query"),
        ("https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid/SYNTHETIC_PATH", "can't have a path or query"),
        ("wss://SYNTHETIC_USER@fixture.invalid:SYNTHETIC_PORT", "bad port"),
        ("fixture.invalid:SYNTHETIC_PORT", "bad port"),
        ("ftp://SYNTHETIC_USER@fixture.invalid/?q=SYNTHETIC_QUERY", "unsupported scheme"),
        ("SYNTHETIC_SCHEME://fixture.invalid", "unsupported scheme"),
        ("https://[SYNTHETIC_HOST", "unclosed ["),
        ("https://:SYNTHETIC_PORT", "no host"),
        ("ssh://SYNTHETIC_USER@fixture.invalid:SYNTHETIC_PORT/SYNTHETIC_PATH?SYNTHETIC_QUERY", "bad port"),
        ("ssh://SYNTHETIC_USER@-fixture.invalid/SYNTHETIC_PATH", "ssh://[user@]host[:port][/socket]"),
        ("ssh://SYNTHETIC_USER@fixture.invalid/SYNTHETIC_PATH'SYNTHETIC_QUERY", "characters ssh can't forward"),
    ] {
        for from_environment in [false, true] {
            for backtrace in ["0", "1"] {
                for args in [["ls"].as_slice(), &["ls", "--json"]] {
                    let mut command = Command::new(env!("CARGO_BIN_EXE_rex-tui"));
                    command.kill_on_drop(true).env_remove("REX_OX_API_REVISION").env("RUST_LIB_BACKTRACE", backtrace);
                    if from_environment {
                        command.env("REX_SERVER", endpoint).env_remove("REX_SOCKET");
                    } else {
                        command.env_remove("REX_SERVER").env_remove("REX_SOCKET").args(["-S", endpoint]);
                    }
                    let output = tokio::time::timeout(Duration::from_secs(5), command.args(args).output())
                        .await
                        .unwrap()
                        .unwrap();
                    let case = format!("{endpoint} {args:?} environment={from_environment} backtrace={backtrace}");
                    assert_eq!(output.status.code(), Some(1), "{case}: {output:?}");
                    assert!(output.stdout.is_empty(), "{case}: {output:?}");
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    if args.len() == 2 {
                        assert_eq!(stderr, "Error: Could not connect to Rex\n", "{case}");
                    } else {
                        assert!(stderr.contains(message), "{case}: {stderr}");
                    }
                    assert!(!stderr.contains("SYNTHETIC"), "{case}: {stderr}");
                }
            }
        }
    }
}

/// A stand-in for ssh that fails the way OpenSSH does when the host doesn't resolve.
fn failing_ssh(dir: &std::path::Path, stderr: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("ssh");
    std::fs::write(&path, format!("#!/bin/sh\necho '{stderr}' >&2\nexit 255\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[tokio::test]
async fn connection_failures_name_the_server_by_its_label() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("label-stubs");
    let (resolve, detail) = (dir.join("resolve"), dir.join("detail"));
    std::fs::create_dir_all(&resolve).unwrap();
    std::fs::create_dir_all(&detail).unwrap();
    let stub = failing_ssh(
        &resolve,
        "ssh: Could not resolve hostname fixture.invalid?SYNTHETIC_QUERY: Name or service not known",
    );
    let other = failing_ssh(&detail, "ssh: fixture.invalid#SYNTHETIC_FRAG: Permission denied");
    for (endpoint, ssh, expected) in [
        ("ssh://SYNTHETIC_USER@fixture.invalid?SYNTHETIC_QUERY", &stub, "ssh couldn't find the host the server."),
        ("ssh://fixture.invalid#SYNTHETIC_FRAG/run/x.sock", &other, "ssh couldn't log in to the server."),
        ("ssh://SYNTHETIC_USER@fixture.invalid", &stub, "ssh couldn't find the host fixture.invalid."),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_rex-tui"))
            .args(["-S", endpoint, "ls"])
            .env_remove("REX_OX_API_REVISION")
            .env("REX_SSH_COMMAND", ssh)
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{endpoint}: {stderr}");
        assert!(!stderr.contains("SYNTHETIC"), "{endpoint}: {stderr}");
    }
}

#[tokio::test]
async fn net_connection_failures_name_the_server_by_its_label() {
    for (endpoint, expected) in [
        ("https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid:8443", "connect the server"),
        ("https://fixture.invalid:8443", "connect https://fixture.invalid:8443"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_rex-tui"))
            .args(["-S", endpoint, "ls"])
            .env_remove("REX_OX_API_REVISION")
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{endpoint}: {stderr}");
        assert!(!stderr.contains("SYNTHETIC"), "{endpoint}: {stderr}");
    }
}
