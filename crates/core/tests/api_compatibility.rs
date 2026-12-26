//! Opt-in lifecycle probe for an explicitly provisioned, disposable Unix server.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rex_core::{
    control::{Control, Event},
    fs_transfer,
    pane::Pane,
    session::{
        self,
        create::{CreateSession, Direction, NewBlock, NewLayer, NewSplit, NewWindow, Side},
    },
    stream::{self, DataMsg},
    view::SessionView,
};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{UnixListener, UnixStream},
    sync::{mpsc, oneshot, watch},
    time::Instant,
};

#[tokio::test]
#[ignore = "use only a fresh, isolated lab server with no open pairing window or paired devices"]
async fn local_pairing_wire_contract() {
    let socket = std::env::var("REX_API_TEST_SOCKET").expect("set the disposable lab Unix socket explicitly");
    let expected: u64 = std::env::var("REX_API_TEST_REVISION").unwrap().parse().unwrap();
    assert!(Path::new(&socket).is_absolute() && Path::new(&socket).ends_with("rex-run/server.sock"));
    assert!(Path::new(&socket).components().any(|part| part.as_os_str() == "rex-lab"));
    let (ctl, _events) = Control::connect_as(&format!("unix://{socket}"), "rex-pairing-api-probe").await.unwrap();
    let info = ctl.connection_info().unwrap();
    assert_eq!(info.revision, expected);
    let bootstrap =
        ctl.call("session.bootstrap", json!({"event_scope": "all", "attach_session_ids": []})).await.unwrap();
    let status = ctl.call("server.status", json!({})).await.unwrap();
    let version = session::server_version(&ctl).await.unwrap();
    println!(
        "Rex {}: selected r{}, advertised r{}–r{}, limit {} bytes",
        version.rex_version, info.revision, info.server_min_revision, info.server_max_revision, info.max_message_bytes
    );
    assert!(matches!(
        (version.rex_version.as_str(), info.server_max_revision, expected),
        ("1.1.0-snapshot.3842" | "1.1.0-snapshot.3872", 74, 73..=74)
            | ("1.1.0-snapshot.3811", 73, 69..=73)
            | ("1.1.0-snapshot.3779", 69, 67..=69)
            | ("1.1.0-preview.4", 69, 69)
            | ("1.1.0-snapshot.3750", 67, 57..=67)
            | ("1.1.0-preview.3", 65, 65)
            | ("1.1.0-preview.1" | "1.1.0-snapshot.3518" | "1.1.0-snapshot.3555", 57, 30..=57)
            | ("1.0.2-snapshot.3468", 55, 30..=55)
            | ("1.0.2-snapshot.3416", 50, 30..=50)
            | ("1.0.2-snapshot.3317", 47, 30..=47)
            | ("1.0.2-snapshot.3133" | "1.0.2-preview.3", 41, 30..=41)
            | ("1.0.2-snapshot.3126", 40, 30..=40)
            | ("1.0.2-snapshot.3099", 39, 30..=39)
            | ("1.0.2-preview.2", 37, 30..=37)
            | ("1.0.1", 31, 27 | 29 | 30 | 31)
            | ("0.1.0-snapshot.2742", 27, 27)
            | ("0.1.0-snapshot.2683", 25, 20)
    ));
    let supports_pairing = expected >= 30;
    for snapshot in [&status, &bootstrap["server_status"]] {
        assert!(snapshot["instance_id"].as_str().is_some());
        if supports_pairing {
            assert_eq!(snapshot["pairing"], json!({"state": "off"}));
        } else {
            assert!(snapshot.get("pairing").is_none());
        }
    }
    let device_id = format!("nodekey:{}", "ab".repeat(32));
    // Never open a window: these calls check only the closed, empty lab state.
    for action in ["close", "confirm", "reject", "remove"] {
        let args = if action == "close" { json!({}) } else { json!({"device_id": device_id}) };
        let result = ctl.call(&format!("server.pairing.{action}"), args).await;
        if supports_pairing && action == "close" {
            assert_eq!(result.unwrap(), json!({"pairing": {"state": "off"}}));
        } else {
            let code = match (info.server_max_revision, supports_pairing) {
                (_, true) => "not_found",
                (31, false) => "revision_too_low",
                _ => "method_not_found",
            };
            assert_eq!(rex_core::control::rpc_error_code(&result.unwrap_err()), Some(code), "{action}");
        }
    }
    ctl.close();
}

#[tokio::test]
#[ignore = "start an isolated Rex server and provision the api-compat-fixture session first"]
async fn live_control_terminal_and_reconnect() {
    let socket = std::env::var("REX_API_TEST_SOCKET").expect("set the disposable Unix socket explicitly");
    let relay_path = std::env::var("REX_API_TEST_RELAY").expect("set an unused Unix socket path for the test relay");
    let expected: u64 =
        std::env::var("REX_API_TEST_REVISION").expect("set the expected negotiated revision").parse().unwrap();
    assert!(Path::new(&socket).is_absolute() && Path::new(&relay_path).is_absolute());
    let endpoint = format!("unix://{socket}");
    let listener = UnixListener::bind(&relay_path).unwrap();
    let (drop_transport, dropped) = oneshot::channel();
    let relay = tokio::spawn(async move {
        {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut server = UnixStream::connect(&socket).await.unwrap();
            tokio::select! {
                result = copy_bidirectional(&mut client, &mut server) => panic!("relay closed before interruption: {result:?}"),
                result = dropped => result.unwrap(),
            }
        }
        let (mut client, _) = listener.accept().await.unwrap();
        let mut server = UnixStream::connect(&socket).await.unwrap();
        copy_bidirectional(&mut client, &mut server).await.unwrap();
    });
    let result = tokio::time::timeout(Duration::from_secs(20), async {
        let (ctl, mut events) =
            Control::connect_as(&format!("unix://{relay_path}"), "rex-tui-api-probe").await.unwrap();
        let info = ctl.connection_info().unwrap();
        let identity = ctl.client_on_connection(ctl.connection()).unwrap();
        let (bootstrapped, _) = session::bootstrap(&ctl).await.unwrap();
        let version = session::server_version(&ctl).await.unwrap();
        println!(
            "Rex {}: selected r{}, advertised r{}–r{}, limit {} bytes",
            version.rex_version,
            info.revision,
            info.server_min_revision,
            info.server_max_revision,
            info.max_message_bytes
        );
        assert_eq!(info.revision, expected);
        let (observer, _events) = Control::connect_observer(&endpoint, "rex-api-observer-probe").await.unwrap();
        assert_eq!(observer.connection_info(), Some(info));
        assert_ne!(observer.client_id, identity);
        session::server_status(&observer).await.unwrap();
        observer.close();
        println!("Independent observer selected r{} with the same server range and message limit", info.revision);
        session::server_status(&ctl).await.unwrap();
        let keymap = ctl.call("client.keymap", json!({})).await.unwrap();
        // The file browser gained a method without a new API revision or a palette action.
        if matches!(version.rex_version.as_str(), "1.1.0-snapshot.3842" | "1.1.0-snapshot.3872") && expected >= 73 {
            let name = "com.superlogical.fs.menu";
            let menu = keymap["actions"].as_array().unwrap().iter().find(|row| row["name"] == name);
            assert_eq!(menu.is_some(), version.rex_version == "1.1.0-snapshot.3872");
            if let Some(row) = menu {
                assert_eq!(row["kind"], "block");
                assert!(row.get("title").is_none());
                assert!(row["args"]["properties"]["at"].is_object());
            }
        }
        let entries = session::list_sessions(&ctl).await.unwrap();
        let entry = entries.iter().find(|s| s.label == "api-compat-fixture").expect("disposable fixture session");
        assert!(bootstrapped.iter().any(|s| s.id == entry.id));
        let view = session::attach(&ctl, &entry.id).await.unwrap();
        session_label(&ctl, &mut events, &entry.id, "api-compat-renamed").await;
        let block = session::blocks(&view).next().unwrap()["block_id"].as_str().unwrap();
        let before = shell_round_trip(&ctl, &endpoint, &entry.id, block, None).await;

        drop_transport.send(()).unwrap();
        let mut lost = false;
        loop {
            match events.recv().await.expect("control events ended") {
                Event::Lost(_) => lost = true,
                Event::Back { resumed, .. } => {
                    assert!(lost && resumed, "expected a resumed control connection after loss");
                    break;
                }
                Event::Gone(why) => panic!("reconnect failed: {why}"),
                Event::Server { .. } => {}
            }
        }
        assert_eq!(ctl.connection_info(), Some(info));
        assert_eq!(ctl.client_on_connection(ctl.connection()).as_deref(), Some(identity.as_str()));
        // No fresh attach: the resumed client must still have the original session.
        session_label(&ctl, &mut events, &entry.id, "api-compat-fixture").await;
        shell_round_trip(&ctl, &endpoint, &entry.id, block, Some(&before)).await;
        check_creation_replies(&ctl).await;
        ctl.close();
    })
    .await;
    relay.abort();
    result.expect("timed out waiting for the disposable terminal fixture");
}

async fn check_creation_replies(ctl: &Control) {
    let connection = ctl.connection();
    let action = || ctl.prepare_creation(connection).unwrap();
    let made = action().with(CreateSession::shell(Some("api-create-fixture"), None)).send().await.unwrap();
    let [initial] = made.initial_windows.as_deref().expect("initial window") else {
        panic!("expected exactly one initial window");
    };
    let s = &made.session_id;
    session::attach(ctl, s).await.unwrap();
    let window = action().with(NewWindow::new(s, session::shell_layout(None))).send().await.unwrap();
    let mut split = NewSplit::new(s, session::shell_layout(None), Direction::Horizontal, Side::After);
    split.anchor_id = Some(window.block_ids[0].clone());
    let split = action().with(split).send().await.unwrap();
    assert_eq!(split.anchor_id, window.block_ids[0]);
    assert_eq!(split.split_ids.len(), 1);
    let layer = action()
        .with(NewLayer {
            session_id: s.clone(),
            layout: session::shell_layout(None),
            bounds: [0.15, 0.12, 0.7, 0.72],
            window_id: None,
            focus: Some(true),
        })
        .send()
        .await
        .unwrap();
    let block = action()
        .with(NewBlock { session_id: s.clone(), flavor: session::SHELL_FLAVOR.into(), options: None, label: None })
        .send()
        .await
        .unwrap();
    let raw = ctl.call_on_connection(connection, "session.view", json!({"session_id": s})).await.unwrap();
    let raw = session::unwrap_view(raw);
    let view = SessionView::of(&raw);
    assert!(view.window(&initial.window_id).is_some());
    assert!(view.window(&window.window_id).is_some());
    for id in [&initial.block_ids[0], &window.block_ids[0], &split.block_ids[0], &layer.block_ids[0]] {
        assert!(view.block(id).is_some());
    }
    assert!(view.block(&block.block_id).is_none());
    let inventory = ctl.call_on_connection(connection, "session.list_blocks", json!({"session_id": s})).await.unwrap();
    assert!(inventory["blocks"].as_array().unwrap().iter().any(|b| b["block_id"] == block.block_id));
    let [initial, window, split, layer] = [initial.revision, window.revision, split.revision, layer.revision]
        .map(|revision| revision.expect("create reply revision"));
    assert!(initial < window && window < split && split < layer);
    assert_eq!(block.revision, Some(layer));
    assert_eq!(view.revision(), layer);
    ctl.call_on_connection(connection, "session.destroy", json!({"session_id": s})).await.unwrap();
    println!("five creation replies matched the authoritative view and detached inventory");
}

async fn session_label(ctl: &Control, events: &mut mpsc::UnboundedReceiver<Event>, session: &str, label: &str) {
    ctl.call("session.set_label", json!({"session_id": session, "label": label})).await.unwrap();
    loop {
        match events.recv().await.expect("control events ended") {
            Event::Server { event, .. } => {
                let change = &event["payload"]["event"];
                if event["type"] == "session_event"
                    && change["type"] == "session_label_changed"
                    && change["payload"]["label"] == label
                {
                    break;
                }
            }
            Event::Lost(why) => panic!("control lost while waiting for a label event: {why}"),
            Event::Gone(why) => panic!("control gone while waiting for a label event: {why}"),
            Event::Back { .. } => panic!("unexpected reconnect while waiting for a label event"),
        }
    }
}

async fn shell_round_trip(ctl: &Control, endpoint: &str, session: &str, block: &str, previous: Option<&str>) -> String {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let _cancel = stream::spawn(ctl.clone(), endpoint.to_owned(), session.to_owned(), block.to_owned(), tx);
    // This marker cannot be confused with the typed command or an older run's output.
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let marker = format!("REX_API_PROBE_{stamp}");
    let text = format!("printf 'REX_API_PROBE_%s\\n' '{stamp}'\r");
    let mut pane = None;
    let mut sent = false;
    while let Some(msg) = rx.recv().await {
        match msg {
            DataMsg::Open { nonce, .. } => pane = Some(Pane::new(nonce).unwrap()),
            DataMsg::Chunk { bytes, .. } => {
                let pane = pane.as_mut().expect("stream opens before delivering bytes");
                pane.feed(&bytes);
                if pane.ready() && !sent {
                    if let Some(previous) = previous {
                        assert!(
                            pane.select_all() && pane.selection_text().is_some_and(|s| s.contains(previous)),
                            "the reattached snapshot must contain output written before disconnect"
                        );
                    }
                    ctl.call(
                        "com.superlogical.terminal.write",
                        json!({"session_id": session, "block_id": block, "args": {"data": text}}),
                    )
                    .await
                    .unwrap();
                    sent = true;
                }
                if sent && pane.select_all() && pane.selection_text().is_some_and(|s| s.contains(&marker)) {
                    return marker;
                }
            }
            DataMsg::Closed { why, .. } => panic!("fixture stream closed: {why}"),
        }
    }
    panic!("fixture stream ended without the expected output");
}

/// Forwards connections to `socket` until told to stall them. A stalled
/// connection stays open but carries nothing either way, as a socket does
/// across a laptop's sleep or a network change. Connections made after a
/// stall are forwarded.
fn stalling_relay(
    listener: UnixListener,
    socket: String,
    data_only: bool,
) -> (watch::Sender<u32>, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let (stall, _) = watch::channel(0u32);
    let stalls = stall.clone();
    let data_connections = Arc::new(AtomicUsize::new(0));
    let counted = data_connections.clone();
    let task = tokio::spawn(async move {
        loop {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut server = UnixStream::connect(&socket).await.unwrap();
            let mut stalled = stalls.subscribe();
            let generation = *stalled.borrow();
            let counted = counted.clone();
            tokio::spawn(async move {
                // The upgrade request's first line names the endpoint.
                let mut head = vec![0u8; 4096];
                let n = client.read(&mut head).await.unwrap();
                let is_data = head[..n].starts_with(b"GET /api/data");
                if is_data {
                    counted.fetch_add(1, Ordering::SeqCst);
                }
                server.write_all(&head[..n]).await.unwrap();
                if data_only && !is_data {
                    let _ = copy_bidirectional(&mut client, &mut server).await;
                    return;
                }
                tokio::select! {
                    _ = copy_bidirectional(&mut client, &mut server) => {}
                    _ = async { stalled.wait_for(|g| *g > generation).await.is_ok() } => std::future::pending::<()>().await,
                }
            });
        }
    });
    (stall, data_connections, task)
}

/// Waits on `rx` until the pane holds `marker`, following the stream across
/// a fresh start.
async fn wait_for_marker(rx: &mut mpsc::UnboundedReceiver<DataMsg>, pane: &mut Option<Pane>, marker: &str) {
    loop {
        if pane
            .as_mut()
            .is_some_and(|p| p.ready() && p.select_all() && p.selection_text().is_some_and(|s| s.contains(marker)))
        {
            return;
        }
        match rx.recv().await.expect("stream ended") {
            DataMsg::Open { nonce, .. } => *pane = Some(Pane::new(nonce).unwrap()),
            DataMsg::Chunk { bytes, .. } => pane.as_mut().expect("stream opens before delivering bytes").feed(&bytes),
            DataMsg::Closed { why, .. } => panic!("stream closed: {why}"),
        }
    }
}

async fn print_marker(ctl: &Control, session: &str, block: &str, tag: &str) -> String {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let text = format!("printf 'REX_{tag}_%s\\n' '{stamp}'\r");
    ctl.call(
        "com.superlogical.terminal.write",
        json!({"session_id": session, "block_id": block, "args": {"data": text}}),
    )
    .await
    .unwrap();
    format!("REX_{tag}_{stamp}")
}

/// Stalls the fixture's data connection, or every connection, after the
/// stream is flowing, then checks that output printed afterwards reaches
/// the pane, and how long that takes.
async fn stalled_stream_recovers(data_only: bool) {
    let socket = std::env::var("REX_API_TEST_SOCKET").expect("set the disposable Unix socket explicitly");
    let relay_path = std::env::var("REX_API_TEST_RELAY").expect("set an unused Unix socket path for the test relay");
    let limit: u64 = std::env::var("REX_API_TEST_STALL_LIMIT_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(150);
    assert!(Path::new(&socket).is_absolute() && Path::new(&relay_path).is_absolute());
    let _ = std::fs::remove_file(&relay_path);
    let endpoint = format!("unix://{relay_path}");
    let (stall, _, relay) = stalling_relay(UnixListener::bind(&relay_path).unwrap(), socket, data_only);

    let (ctl, mut events) = Control::connect_as(&endpoint, "rex-tui-stall-probe").await.unwrap();
    session::bootstrap(&ctl).await.unwrap();
    let entries = session::list_sessions(&ctl).await.unwrap();
    let entry = entries.iter().find(|s| s.label == "api-compat-fixture").expect("disposable fixture session");
    let view = session::attach(&ctl, &entry.id).await.unwrap();
    let block = session::blocks(&view).next().unwrap()["block_id"].as_str().unwrap().to_owned();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let _cancel = stream::spawn(ctl.clone(), endpoint.clone(), entry.id.clone(), block.clone(), tx);
    let mut pane = None;
    let first = print_marker(&ctl, &entry.id, &block, "BEFORE_STALL").await;
    tokio::time::timeout(Duration::from_secs(20), wait_for_marker(&mut rx, &mut pane, &first))
        .await
        .expect("the stream flows before the stall");

    stall.send_modify(|g| *g += 1);
    let stalled_at = Instant::now();
    println!("stalled {} at 0 s", if data_only { "the data connection" } else { "every connection" });
    if !data_only {
        // Control notices on its own; output can only be asked for once it's back.
        loop {
            match tokio::time::timeout(Duration::from_secs(limit), events.recv()).await {
                Ok(Some(Event::Back { resumed, .. })) => {
                    println!("control back (resumed {resumed}) at {} s", stalled_at.elapsed().as_secs());
                    break;
                }
                Ok(Some(Event::Lost(why))) => println!("control lost at {} s: {why}", stalled_at.elapsed().as_secs()),
                Ok(Some(Event::Gone(why))) => panic!("control gone: {why}"),
                Ok(Some(Event::Server { .. })) => {}
                Ok(None) => panic!("control events ended"),
                Err(_) => panic!("control didn't come back within {limit} s"),
            }
        }
    }
    let after = print_marker(&ctl, &entry.id, &block, "AFTER_STALL").await;
    let seen = tokio::time::timeout(Duration::from_secs(limit), wait_for_marker(&mut rx, &mut pane, &after)).await;
    let waited = stalled_at.elapsed().as_secs();
    ctl.close();
    relay.abort();
    let _ = std::fs::remove_file(&relay_path);
    assert!(seen.is_ok(), "output printed after the stall never reached the pane ({waited} s)");
    println!("output after the stall reached the pane at {waited} s");
}

#[tokio::test]
#[ignore = "start an isolated Rex server and provision the api-compat-fixture session first"]
async fn a_stalled_data_connection_recovers() {
    stalled_stream_recovers(true).await;
}

#[tokio::test]
#[ignore = "start an isolated Rex server and provision the api-compat-fixture session first"]
async fn every_connection_stalled_recovers() {
    stalled_stream_recovers(false).await;
}

/// A pane with nothing to say stays on its first data connection: the
/// server's answers to the client's pings are enough to keep it.
#[tokio::test]
#[ignore = "start an isolated Rex server and provision the api-compat-fixture session first"]
async fn a_quiet_stream_stays_on_one_connection() {
    let socket = std::env::var("REX_API_TEST_SOCKET").expect("set the disposable Unix socket explicitly");
    let relay_path = std::env::var("REX_API_TEST_RELAY").expect("set an unused Unix socket path for the test relay");
    let quiet: u64 = std::env::var("REX_API_TEST_QUIET_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(180);
    assert!(Path::new(&socket).is_absolute() && Path::new(&relay_path).is_absolute());
    let _ = std::fs::remove_file(&relay_path);
    let endpoint = format!("unix://{relay_path}");
    let (_stall, data_connections, relay) = stalling_relay(UnixListener::bind(&relay_path).unwrap(), socket, true);

    let (ctl, _events) = Control::connect_as(&endpoint, "rex-tui-quiet-probe").await.unwrap();
    let info = ctl.connection_info().unwrap();
    let version = session::server_version(&ctl).await.unwrap();
    println!("Rex {}: selected r{}", version.rex_version, info.revision);
    session::bootstrap(&ctl).await.unwrap();
    let entries = session::list_sessions(&ctl).await.unwrap();
    let entry = entries.iter().find(|s| s.label == "api-compat-fixture").expect("disposable fixture session");
    let view = session::attach(&ctl, &entry.id).await.unwrap();
    let block = session::blocks(&view).next().unwrap()["block_id"].as_str().unwrap().to_owned();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let _cancel = stream::spawn(ctl.clone(), endpoint.clone(), entry.id.clone(), block.clone(), tx);
    let mut pane = None;
    let first = print_marker(&ctl, &entry.id, &block, "BEFORE_QUIET").await;
    tokio::time::timeout(Duration::from_secs(20), wait_for_marker(&mut rx, &mut pane, &first)).await.unwrap();

    println!("quiet for {quiet} s");
    tokio::time::sleep(Duration::from_secs(quiet)).await;
    let after = print_marker(&ctl, &entry.id, &block, "AFTER_QUIET").await;
    tokio::time::timeout(Duration::from_secs(20), wait_for_marker(&mut rx, &mut pane, &after)).await.unwrap();
    let opened = data_connections.load(Ordering::SeqCst);
    ctl.close();
    relay.abort();
    let _ = std::fs::remove_file(&relay_path);
    assert_eq!(opened, 1, "a quiet stream reconnected");
    println!("output after {quiet} s of quiet arrived on the first data connection");
}

/// The session's detached fs blocks, which no window shows.
async fn fs_blocks(ctl: &Control, session: &str) -> Vec<String> {
    let list = ctl.call("session.list_blocks", json!({"session_id": session})).await.unwrap();
    list["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["flavor"] == fs_transfer::FLAVOR)
        .map(|b| b["block_id"].as_str().unwrap().to_owned())
        .collect()
}

fn write_tree(root: &Path) -> Vec<std::path::PathBuf> {
    std::fs::create_dir_all(root.join("tree/empty")).unwrap();
    std::fs::write(root.join("tree/note.txt"), b"note\n").unwrap();
    let bytes: Vec<u8> = (0..300).flat_map(|_| 0..=255u8).collect();
    std::fs::write(root.join("part.bin"), bytes).unwrap();
    vec![root.join("tree"), root.join("part.bin")]
}

fn assert_same_tree(a: &Path, b: &Path) {
    assert_eq!(std::fs::read(a.join("tree/note.txt")).unwrap(), b"note\n");
    assert_eq!(std::fs::read(a.join("tree/note.txt")).unwrap(), std::fs::read(b.join("tree/note.txt")).unwrap());
    assert_eq!(std::fs::read(a.join("part.bin")).unwrap(), std::fs::read(b.join("part.bin")).unwrap());
    assert!(a.join("tree/empty").is_dir() && b.join("tree/empty").is_dir());
}

#[tokio::test]
#[ignore = "start an isolated Rex server and provision the api-compat-fixture session first"]
async fn live_fs_transfer_round_trip() {
    use std::os::unix::fs::PermissionsExt;
    let socket = std::env::var("REX_API_TEST_SOCKET").expect("set the disposable Unix socket explicitly");
    let expected: u64 =
        std::env::var("REX_API_TEST_REVISION").expect("set the expected negotiated revision").parse().unwrap();
    // The lab server runs on this machine, so both ends are checked here.
    let base = std::env::var("REX_API_TEST_FS_DIR").expect("set an empty scratch directory for both ends");
    let base = Path::new(&base);
    assert!(Path::new(&socket).is_absolute() && base.is_absolute());
    assert!(std::fs::read_dir(base).unwrap().next().is_none(), "REX_API_TEST_FS_DIR must be empty");
    let endpoint = format!("unix://{socket}");
    let (ctl, _events) = Control::connect_as(&endpoint, "rex-tui-api-probe").await.unwrap();
    let info = ctl.connection_info().unwrap();
    assert_eq!(info.revision, expected);
    session::bootstrap(&ctl).await.unwrap();
    let entries = session::list_sessions(&ctl).await.unwrap();
    let entry = entries.iter().find(|s| s.label == "api-compat-fixture").expect("disposable fixture session");
    session::attach(&ctl, &entry.id).await.unwrap();
    let connection = ctl.connection();
    let remote = base.join("remote");
    std::fs::create_dir_all(remote.join("dest")).unwrap();
    let remote_dir = remote.to_str().unwrap().to_owned();
    let target =
        |working_dir| fs_transfer::Target { ctl: &ctl, connection, server: &endpoint, session: &entry.id, working_dir };
    let local = base.join("local");
    let roots = write_tree(&local);
    let plan = fs_transfer::UploadPlan::new(&roots, fs_transfer::LIMITS).unwrap();

    if expected < fs_transfer::MIN_REVISION {
        let err = fs_transfer::upload(target(&remote_dir), &plan, Some("dest"), |_| {}).await.unwrap_err();
        assert_eq!(err.downcast_ref(), Some(&fs_transfer::Unsupported::Revision(expected)));
        assert!(std::fs::read_dir(remote.join("dest")).unwrap().next().is_none());
        println!("r{expected}: transfers refused before any block was made");
        ctl.close();
        return;
    }

    assert!(fs_blocks(&ctl, &entry.id).await.is_empty(), "the session already has an fs block");
    let up = fs_transfer::upload(target(&remote_dir), &plan, Some("dest"), |_| {}).await.unwrap();
    assert_eq!(up.path, remote.join("dest").to_str().unwrap());
    assert_eq!(up.counts, fs_transfer::Counts { roots: 2, entries: 4, size: 76_805 });
    assert_same_tree(&remote.join("dest"), &local);

    let downloads = base.join("downloads");
    std::fs::create_dir(&downloads).unwrap();
    let dest_dir = remote.join("dest").to_str().unwrap().to_owned();
    let paths = ["tree".to_owned(), "part.bin".to_owned()];
    let down = fs_transfer::download(target(&dest_dir), &paths, &downloads, "lab download", |_| {}).await.unwrap();
    assert_eq!(down.path, downloads.join("lab download"));
    assert_eq!(down.counts, up.counts);
    assert_eq!(down.skipped_links, 0);
    assert_same_tree(&down.path, &local);
    let one = ["part.bin".to_owned()];
    for name in ["part.bin", "part (2).bin"] {
        let single = fs_transfer::download(target(&dest_dir), &one, &downloads, "unused", |_| {}).await.unwrap();
        assert_eq!(single.path, downloads.join(name));
        let mode = std::fs::metadata(&single.path).unwrap().permissions().mode();
        assert_eq!(mode & 0o7111, 0, "{name} is executable or privileged: {mode:o}");
    }
    let mut published: Vec<_> = std::fs::read_dir(&downloads).unwrap().map(|e| e.unwrap().file_name()).collect();
    published.sort();
    assert_eq!(published, ["lab download", "part (2).bin", "part.bin"], "staging was left behind");

    let proj = remote.join("proj");
    std::fs::create_dir_all(proj.join("bin")).unwrap();
    std::fs::create_dir(proj.join("src")).unwrap();
    std::fs::write(proj.join("bin/run.sh"), b"run\n").unwrap();
    std::fs::write(proj.join("src/main.py"), b"main\n").unwrap();
    std::os::unix::fs::symlink("../src/main.py", proj.join("bin/main")).unwrap();
    let linked =
        fs_transfer::download(target(&remote_dir), &["proj".to_owned()], &downloads, "unused", |_| {}).await.unwrap();
    assert_eq!(linked.path, downloads.join("proj"));
    assert_eq!(linked.counts, fs_transfer::Counts { roots: 1, entries: 6, size: 9 });
    assert_eq!(linked.skipped_links, 1);
    for (subdir, file, bytes) in [("bin", "run.sh", &b"run\n"[..]), ("src", "main.py", &b"main\n"[..])] {
        let dir = linked.path.join(subdir);
        assert!(std::fs::symlink_metadata(&dir).unwrap().is_dir());
        let mut entries = std::fs::read_dir(dir).unwrap();
        let entry = entries.next().unwrap().unwrap();
        assert_eq!(entry.file_name(), file);
        assert!(entry.file_type().unwrap().is_file());
        assert_eq!(std::fs::read(entry.path()).unwrap(), bytes);
        assert!(entries.next().is_none());
    }
    assert!(std::fs::symlink_metadata(&linked.path).unwrap().is_dir());
    assert_eq!(std::fs::read_dir(&linked.path).unwrap().count(), 2);

    // Cancelled after its first message: no end message, so the existing
    // remote file must be unchanged.
    let big = base.join("big");
    std::fs::create_dir(&big).unwrap();
    std::fs::write(big.join("part.bin"), vec![0x5a; 4 << 20]).unwrap();
    let before = std::fs::read(remote.join("dest/part.bin")).unwrap();
    let plan = fs_transfer::UploadPlan::new(&[big.join("part.bin")], fs_transfer::LIMITS).unwrap();
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let mut cancel = Some(cancel_tx);
    let on_progress = move |p: fs_transfer::Progress| {
        if p.done > 0 {
            cancel.take().map(|c| c.send(()));
        }
    };
    tokio::select! {
        r = fs_transfer::upload(target(&remote_dir), &plan, Some("dest"), on_progress) => panic!("not cancelled: {r:?}"),
        _ = cancel_rx => {}
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(std::fs::read(remote.join("dest/part.bin")).unwrap(), before, "a cancelled upload changed the file");

    // Over a limit: refused before any block is made.
    let few = fs_transfer::Limits { entries: 3, ..fs_transfer::LIMITS };
    assert!(fs_transfer::UploadPlan::new(&roots, few).unwrap_err().is::<fs_transfer::OverLimit>());

    let err =
        fs_transfer::download(target(&dest_dir), &["missing".to_owned()], &downloads, "x", |_| {}).await.unwrap_err();
    println!("missing source: {err:#}");
    assert_eq!(std::fs::read_dir(&downloads).unwrap().count(), 4, "a failed download left something behind");

    // Every job closed its block, the cancelled one included.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fs_blocks(&ctl, &entry.id).await, Vec::<String>::new(), "a detached fs block was left behind");
    println!(
        "r{expected}: uploaded and downloaded {} roots, {} entries, {} bytes; skip, cancel, collision and cleanup checks passed",
        up.counts.roots, up.counts.entries, up.counts.size
    );
    ctl.close();
}
