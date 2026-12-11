use std::{fs, path::PathBuf, process::Output, time::Duration};

use futures_util::StreamExt;
use rex_core::control::test_support::SHORT_REPLY_DEADLINE_ENDPOINT;
use serde_json::json;
use tokio::process::Command;
use tokio_tungstenite::tungstenite::Message;
use unicode_width::UnicodeWidthStr;

#[path = "../src/app/test_peer.rs"]
mod test_peer;
use test_peer::Peer;

fn cli(endpoint: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rex-tui"));
    cmd.args(["-S", endpoint]).env_remove("REX_OX_API_REVISION").kill_on_drop(true);
    cmd
}

struct BareHostTestBinary(PathBuf);

impl BareHostTestBinary {
    fn pin() -> Self {
        let binary = PathBuf::from(env!("CARGO_BIN_EXE_rex-tui"));
        let pinned = binary.with_file_name(format!("rex-tui-bare-host-fixture-{}", std::process::id()));
        fs::hard_link(binary, &pinned).unwrap();
        let fixture = Self(pinned);
        // A concurrent stock build can replace Cargo's binary without the
        // port guard. Verify the inode we will execute, not the mutable path.
        let marker = rex_core::server::test_support::BARE_HOST_TEST_PORTS.as_bytes();
        assert!(fs::read(&fixture.0).unwrap().windows(marker.len()).any(|window| window == marker));
        fixture
    }
}

impl Drop for BareHostTestBinary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn short_deadline_cli(endpoint: &str) -> Command {
    let mut cmd = cli(endpoint);
    cmd.env(SHORT_REPLY_DEADLINE_ENDPOINT, endpoint);
    cmd
}

async fn check_launch(args: &[&str]) {
    let (listener, endpoint) = Peer::listen().await;
    let mut cmd = short_deadline_cli(&endpoint);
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
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(check_launch(&[]), check_launch(&["probe"]), check_launch(&["create", "work"]));
    })
    .await
    .unwrap();
}

async fn exchange(args: &[&str], revision: u64, serve: impl AsyncFnOnce(&mut Peer)) -> Output {
    exchange_using(args, revision, cli, serve).await
}

async fn exchange_using(
    args: &[&str],
    revision: u64,
    build_command: impl FnOnce(&str) -> Command,
    serve: impl AsyncFnOnce(&mut Peer),
) -> Output {
    let (listener, endpoint) = Peer::listen().await;
    let mut command = build_command(&endpoint);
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
async fn bare_host_connection_failure_is_printed_verbatim_for_ls_and_attach() {
    use rex_core::server::test_support::BARE_HOST_TEST_PORTS;
    use tokio::net::TcpSocket;

    // Reserve three closed ports until both child processes exit, without
    // giving either child a way to dial the machine's default ports.
    let closed = std::array::from_fn::<_, 3, _>(|_| {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        socket
    });
    let [first, second, http] = closed.each_ref().map(|socket| socket.local_addr().unwrap().port());
    let fixture = BareHostTestBinary::pin();
    for args in [vec!["ls"], vec!["attach", "work"]] {
        let mut command = Command::new(&fixture.0);
        command
            .args(["-S", "127.0.0.1"])
            .args(args)
            .env(BARE_HOST_TEST_PORTS, format!("{first},{second},{http}"))
            .env_remove("REX_OX_API_REVISION")
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(5), command.output()).await.unwrap().unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(
            output.stderr,
            b"127.0.0.1 did not answer over HTTPS on port 443 or 7297, or over HTTP on port 7297.\n"
        );
    }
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
async fn plain_listing_falls_back_when_the_passive_subscription_is_unavailable() {
    let output = exchange(&["ls"], 24, async |peer| {
        let subscribe = peer.next().await;
        assert_eq!(subscribe["method"], "session.attach_all");
        peer.send(json!({"type":"response", "id":subscribe["id"], "error":{"code":"method_not_found"}})).await;
        let bootstrap = peer.next().await;
        assert_eq!(bootstrap["method"], "session.bootstrap");
        assert_eq!(bootstrap["payload"]["attach_session_ids"], json!([]));
        peer.answer(&bootstrap, json!({"attach_all":{"sessions":[{"session_id":"session:A","label":"Fixture"}]}}))
            .await;
        let view = peer.next().await;
        assert_eq!(view["method"], "session.view");
        assert_eq!(view["payload"]["session_id"], "session:A");
        peer.answer(&view, json!({"windows":[{}]})).await;
    })
    .await;
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "Fixture  1 window    session:A\n");
}

#[tokio::test]
async fn plain_listing_does_not_replace_an_unanswered_subscription() {
    let output = exchange_using(&["ls"], 30, short_deadline_cli, async |peer| {
        assert_eq!(peer.next().await["method"], "session.attach_all");
    })
    .await;
    assert_failure(&output, 1, "the Rex server didn't answer");
}

#[tokio::test]
async fn plain_listing_distinguishes_a_refusal_from_no_reply() {
    let output = exchange(&["ls"], 30, async |peer| {
        let subscribe = peer.next().await;
        assert_eq!(subscribe["method"], "session.attach_all");
        peer.send(json!({"type":"response", "id":subscribe["id"], "error":{"code":"forbidden"}})).await;
    })
    .await;
    assert_failure(&output, 1, "refused the session listing request");
}

/// The plain listing is text for a terminal, so a label or ID that carries a
/// control character, a bidi override or a line separator is escaped instead
/// of splitting the row, reordering it or moving the cursor. Padding follows
/// the displayed label, with a bound, so one long name doesn't push every
/// other row across the terminal.
#[tokio::test]
async fn plain_listing_escapes_controls_and_bounds_the_label_column() {
    let ids = ["session:A", "session:B", "session:C\u{1}", "session:D", "session:E"];
    let long = "x".repeat(200);
    let sessions = json!([
        {"session_id":ids[0], "label":"Build 雪"},
        {"session_id":ids[1], "label":"two\nlines\u{1b}[31m red\u{7f}\u{9b}82"},
        {"session_id":ids[2], "label":""},
        {"session_id":ids[3], "label":long},
        {"session_id":ids[4], "label":"evil\u{202e}gnp.exe\u{2028}next\u{2066}"},
    ]);
    let output = exchange(&["ls"], 27, async |peer| {
        let subscribe = peer.next().await;
        assert_eq!(subscribe["method"], "session.attach_all");
        peer.answer(&subscribe, json!({})).await;
        let list = peer.next().await;
        assert_eq!(list["method"], "session.list");
        peer.answer(&list, json!({"sessions": sessions.clone()})).await;
        for id in ids {
            let view = peer.next().await;
            assert_eq!(view["method"], "session.view");
            assert_eq!(view["payload"]["session_id"], id);
            // Rex omits `windows` for an empty session.
            peer.answer(&view, json!({"revision": 1, "session_id": id})).await;
        }
    })
    .await;
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let text = std::str::from_utf8(&output.stdout).unwrap();
    assert!(text.ends_with('\n'), "{text:?}");
    let lines: Vec<&str> = text.strip_suffix('\n').unwrap().split('\n').collect();
    assert_eq!(lines.len(), ids.len(), "{text:?}");
    // A bidi override, a line or paragraph separator and an isolate can't
    // reach the terminal, where they would reorder or split the row.
    let reorders = |ch: char| matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    for line in &lines {
        assert!(!line.chars().any(char::is_control), "{line:?}");
        assert!(!line.chars().any(reorders), "{line:?}");
    }
    assert!(lines[0].starts_with("Build 雪"), "{text:?}");
    assert!(lines[0].contains("session:A"), "{text:?}");
    let escaped = r"two\u{a}lines\u{1b}[31m red\u{7f}\u{9b}82";
    assert!(lines[1].starts_with(escaped), "{text:?}");
    assert!(lines[2].contains("session:C\\u{1}"), "{text:?}");
    assert!(lines[3].starts_with(&long), "{text:?}");
    let override_label = r"evil\u{202e}gnp.exe\u{2028}next\u{2066}";
    assert!(lines[4].starts_with(override_label), "{text:?}");
    assert!(lines[4].contains("session:E"), "{text:?}");
    let columns: Vec<usize> = lines.iter().map(|line| line[..line.find("0 windows").unwrap()].width()).collect();
    // Labels shorter than the bound share one column, held to the bound even
    // though the widest label here is far longer; a longer label prints in
    // full without padding the other rows out to its own width.
    assert_eq!(columns[0], columns[2], "{columns:?} {text:?}");
    assert_eq!(columns[0], columns[4], "{columns:?} {text:?}");
    assert!(columns[0] <= 42, "{columns:?} {text:?}");
    assert_eq!(columns[1], escaped.width() + 2, "{columns:?} {text:?}");
    assert_eq!(columns[3], long.len() + 2, "{columns:?} {text:?}");
}

#[tokio::test]
async fn plain_listing_distinguishes_literal_escapes_from_controls() {
    let ids = [r"session:A\u{a}", "session:B"];
    let sessions = json!([
        {"session_id": ids[0], "label": r"name\u{a}"},
        {"session_id": ids[1], "label": "name\n"},
    ]);
    let output = exchange(&["ls"], 27, async |peer| {
        let attach = peer.next().await;
        assert_eq!(attach["method"], "session.attach_all");
        peer.answer(&attach, json!({})).await;
        let list = peer.next().await;
        assert_eq!(list["method"], "session.list");
        peer.answer(&list, json!({"sessions": sessions})).await;
        for id in ids {
            let view = peer.next().await;
            assert_eq!(view["payload"]["session_id"], id);
            peer.answer(&view, json!({"revision": 1, "session_id": id})).await;
        }
    })
    .await;
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let text = std::str::from_utf8(&output.stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text:?}");
    assert!(lines[0].starts_with(r"name\\u{a}"), "{text:?}");
    assert!(lines[0].ends_with(r"session:A\\u{a}"), "{text:?}");
    assert!(lines[1].starts_with(r"name\u{a}"), "{text:?}");

    let output = exchange(&["ls", "--json"], 27, async |peer| {
        let list = peer.next().await;
        peer.answer(&list, json!({"sessions": sessions})).await;
    })
    .await;
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        json!([
            {"id": ids[0], "label": r"name\u{a}"},
            {"id": ids[1], "label": "name\n"},
        ])
    );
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

struct NetworkCalls(std::path::PathBuf);

impl NetworkCalls {
    fn new() -> Self {
        let root = std::env::var_os("TMPDIR").filter(|p| !p.is_empty()).unwrap_or_else(|| "/var/tmp".into());
        let dir = std::path::PathBuf::from(root).join(format!("rex-network-calls-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let fixture = Self(dir);
        // A regression must not read the account's SSH config or start OpenSSH.
        let ssh = fixture.0.join("ssh");
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&ssh, "#!/bin/sh\nprintf S >> \"$REX_TEST_NETWORK_CALLS\"\nexit 255\n").unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let output = std::process::Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .arg(fixture.0.join("count.so"))
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/count_network.c"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        fixture
    }

    async fn run(&self, command: &mut Command) -> (Output, (usize, usize)) {
        let log = self.0.join("calls");
        std::fs::write(&log, []).unwrap();
        command
            .env("LD_PRELOAD", self.0.join("count.so"))
            .env("REX_TEST_NETWORK_CALLS", &log)
            .env("REX_SSH_COMMAND", self.0.join("ssh"));
        let output = tokio::time::timeout(Duration::from_secs(5), command.output()).await.unwrap().unwrap();
        let calls = std::fs::read(log).unwrap();
        assert!(!calls.contains(&b'S'), "a refused address reached the SSH launcher: {command:?}");
        let counts = (calls.iter().filter(|&&b| b == b'C').count(), calls.iter().filter(|&&b| b == b'R').count());
        (output, counts)
    }
}

impl Drop for NetworkCalls {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn invalid_endpoints_explain_the_format_without_repeating_the_address_or_dialing() {
    let network = NetworkCalls::new();
    // Positive controls show that both hooks spy on the executable under test.
    for (endpoint, label, calls) in [
        ("https://127.0.0.1:8443", "https://127.0.0.1:8443", (1, 0)),
        ("https://fixture.invalid:8443", "https://fixture.invalid:8443", (0, 1)),
        ("https://[fe80::1%25iface]:8443", "the server", (0, 1)),
    ] {
        let (output, actual) = network.run(cli(endpoint).arg("ls")).await;
        assert_failure(&output, 1, &format!("connect {label}"));
        assert_eq!(actual, calls);
    }
    for (endpoint, message) in [
        ("https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid:8443", "Remove the user name or password"),
        ("https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid", "Remove the user name or password"),
        ("https://fixture.invalid?token=SYNTHETIC_QUERY", "Remove the query string"),
        ("https://fixture.invalid/service?token=SYNTHETIC_QUERY", "Remove the query string"),
        ("https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid/SYNTHETIC_PATH", "Remove the user name or password"),
        ("wss://SYNTHETIC_USER@fixture.invalid:SYNTHETIC_PORT", "Remove the user name or password"),
        ("fixture.invalid:8443?token=SYNTHETIC_QUERY", "Remove the query string"),
        ("https://[::1]?token=SYNTHETIC_QUERY", "Remove the query string"),
        ("https://fixture.invalid#token=SYNTHETIC_FRAG", "Remove the fragment"),
        ("https://fixture.invalid#@SYNTHETIC_FRAG", "Remove the fragment"),
        ("fixture.invalid:8443#SYNTHETIC_FRAG", "Remove the fragment"),
        ("ws://fixture.invalid/#next=https://SYNTHETIC_FRAG", "Remove the fragment"),
        ("fixture.invalid#next=https://SYNTHETIC_FRAG", "Remove the fragment"),
        ("https%3A%2F%2FSYNTHETIC_USER%3ASYNTHETIC_PASS%40fixture.invalid", "Remove percent encoding"),
        ("fixture.invalid%3Ftoken%3DSYNTHETIC_QUERY", "Remove percent encoding"),
        ("https://SYNTHETIC_USER%3ASYNTHETIC_PASS%40fixture.invalid", "Remove percent encoding"),
        ("https://[SYNTHETIC_USER%40fixture.invalid]:8443", "Remove percent encoding"),
        ("https://[::1]%23SYNTHETIC_FRAG", "Remove percent encoding"),
        ("ssh://fixture.invalid%3FSYNTHETIC_QUERY", "Remove percent encoding"),
        ("ssh://fixture.invalid?token=SYNTHETIC_QUERY", "Remove the query string"),
        ("ssh://fixture.invalid?token=SYNTHETIC_QUERY@fixture.invalid", "Remove the query string"),
        ("ssh://fixture.invalid#SYNTHETIC_FRAG/run/rex.sock", "Remove the fragment"),
        ("ssh://operator@fixture.invalid:2222/run/rex.sock#SYNTHETIC_FRAG", "Remove the fragment"),
        ("ssh://operator@fixture.invalid/run/rex.sock?SYNTHETIC_QUERY", "Remove the query string"),
        ("fixture.invalid:SYNTHETIC_PORT", "bad port"),
        ("ftp://SYNTHETIC_USER@fixture.invalid/?q=SYNTHETIC_QUERY", "unsupported scheme"),
        ("SYNTHETIC_SCHEME://fixture.invalid", "unsupported scheme"),
        ("https://[SYNTHETIC_HOST", "unclosed ["),
        ("https://:SYNTHETIC_PORT", "no host"),
        ("ssh://SYNTHETIC_USER@fixture.invalid:SYNTHETIC_PORT/SYNTHETIC_PATH", "bad port"),
        ("ssh://SYNTHETIC_USER@-fixture.invalid/SYNTHETIC_PATH", "ssh://[user@]host[:port][/socket]"),
        ("ssh://SYNTHETIC_USER@fixture.invalid/SYNTHETIC_PATH'SYNTHETIC_QUERY", "characters ssh can't forward"),
    ] {
        for source in ["-S", "REX_SERVER", "REX_SOCKET"] {
            for backtrace in ["0", "1"] {
                for args in [["ls"].as_slice(), &["ls", "--json"]] {
                    let mut command = Command::new(env!("CARGO_BIN_EXE_rex-tui"));
                    command
                        .kill_on_drop(true)
                        .env_remove("REX_OX_API_REVISION")
                        .env_remove("REX_SERVER")
                        .env_remove("REX_SOCKET")
                        .env("RUST_LIB_BACKTRACE", backtrace);
                    if source == "-S" {
                        command.args([source, endpoint]);
                    } else {
                        command.env(source, endpoint);
                    }
                    let (output, calls) = network.run(command.args(args)).await;
                    let case = format!("{endpoint} {args:?} source={source} backtrace={backtrace}");
                    assert_eq!(calls, (0, 0), "connect and resolver calls: {case}");
                    assert_eq!(output.status.code(), Some(1), "{case}: {output:?}");
                    assert!(output.stdout.is_empty(), "{case}: {output:?}");
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    if args.len() == 2 && !message.starts_with("Remove ") {
                        assert_eq!(stderr, "Error: Could not connect to Rex\n", "{case}");
                    } else {
                        assert!(stderr.contains(message), "{case}: {stderr}");
                    }
                    assert!(!stderr.to_ascii_lowercase().contains("synthetic"), "{case}: {stderr}");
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
        "ssh: Could not resolve hostname fixture.invalid,SYNTHETIC_HOST: Name or service not known",
    );
    let other = failing_ssh(&detail, "ssh: fixture.invalid+SYNTHETIC_HOST: Permission denied");
    for (endpoint, ssh, expected) in [
        ("ssh://SYNTHETIC_USER@fixture.invalid,SYNTHETIC_HOST", &stub, "ssh couldn't find the host the server."),
        ("ssh://fixture.invalid+SYNTHETIC_HOST/run/x.sock", &other, "ssh couldn't log in to the server."),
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

#[test]
fn version_names_the_linked_libghostty_vt() {
    let output =
        std::process::Command::new(env!("CARGO_BIN_EXE_rex-tui")).arg("--version").env_clear().output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let library = format!(") libghostty-vt {}\n", ghostty_vt::build_info::version_string().unwrap());
    assert!(text.starts_with(concat!("rex-tui ", env!("CARGO_PKG_VERSION"), " (")), "{text:?}");
    assert!(text.ends_with(&library) && text.lines().count() == 1, "{text:?}");
}
