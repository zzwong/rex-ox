use std::{future::pending, time::Duration};

use tokio::sync::mpsc;

use super::*;
use crate::{
    app::{test_peer::Peer, tests::answer_program_status},
    input::{Input, KeyInfo, Received},
};

#[tokio::test]
async fn details_keep_actions_visible_while_scrolling() {
    let (stop, _rx) = oneshot::channel();
    let (_progress, progress) = watch::channel(Progress { phase: Phase::Copying, done: 1, total: 100 });
    let mut transfer = Transfer {
        job: Some(Job {
            direction: Direction::Download,
            destination: format!("/{}", "destination/".repeat(100)),
            commit: Arc::default(),
            progress,
            last: Progress { phase: Phase::Copying, done: 1, total: 100 },
            stop: Some(stop),
            task: tokio::spawn(pending()),
        }),
        report: None,
        cleanups: Vec::new(),
    };
    for (cols, rows) in [(32, 10), (120, 28)] {
        let mut panel = Panel::Details(Review::default());
        let render = |panel: &mut Panel, transfer: &Transfer| {
            let mut frame = Frame::new(cols, rows);
            panel.draw(&mut frame, Rect { x: 0, y: 0, w: cols, h: rows }, transfer, "fixture");
            (0..rows)
                .map(|y| (0..cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
        };
        let grid = render(&mut panel, &transfer);
        assert!(grid.iter().any(|row| row.contains("x cancel  ·  Esc return")), "{grid:?}");
        assert!(grid.iter().any(|row| row.contains("↓ more")), "{grid:?}");
        if let Panel::Details(review) = &mut panel {
            review.scroll(KeyCode::End);
        }
        let grid = render(&mut panel, &transfer);
        assert!(grid.iter().any(|row| row.contains("↑ previous")), "{grid:?}");
        assert!(grid.iter().any(|row| row.contains("x cancel  ·  Esc return")), "{grid:?}");
    }
    transfer.job.as_mut().unwrap().request_stop(Stop::Cancel);
    let mut frame = Frame::new(32, 10);
    Panel::Details(Review::default()).draw(&mut frame, Rect { x: 0, y: 0, w: 32, h: 10 }, &transfer, "fixture");
    let grid: String = (0..10)
        .flat_map(|y| (0..32).map(move |x| (x, y)))
        .map(|(x, y)| frame.get(x, y).unwrap().text.as_str())
        .collect();
    assert!(grid.contains("Esc return"));
    assert!(!grid.contains("x cancel"));
    transfer.job.take().unwrap().task.abort();
}

#[tokio::test]
async fn short_details_hide_cancel_after_the_upload_end_marker() {
    use std::sync::atomic::{AtomicU32, Ordering};

    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        Message,
        handshake::server::{Request, Response},
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir();
            let pid = std::process::id();
            for _ in 0..32 {
                let n = NEXT.fetch_add(1, Ordering::Relaxed);
                let path = dir.join(format!("rex-tui-upload-footer-{pid}-{n}"));
                match std::fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(err) => panic!("could not create the upload fixture: {err}"),
                }
            }
            panic!("could not reserve a unique upload fixture directory");
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    tokio::time::timeout(Duration::from_secs(8), async {
        let scratch = Scratch::new();
        let local = scratch.0.join("fixture.txt");
        std::fs::write(&local, b"synthetic upload").unwrap();

        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
        let (ctl, _events) = connected.unwrap();
        let connection = ctl.connection();
        let (data_tx, _data) = rex_core::stream::bounded_channel();
        let (msg_tx, _msgs) = mpsc::unbounded_channel();
        let (cols, rows) = (32, 10);
        let view = json!({"session_id":"alloc", "label":"fixture", "active_window_id":"win",
        "windows":[{"window_id":"win","focused_block_id":"left","layers":[{"blocks":[
            {"block_id":"left","flavor":"com.superlogical.terminal.shell"}
        ]}]}]});
        let mut app = App::new(endpoint.clone(), ctl.clone(), "alloc".into(), (1, view), (cols, rows), data_tx, msg_tx);
        let offer = Offer {
            direction: Direction::Upload,
            binding: Binding { connection, session: "alloc".into(), pane: Some("left".into()) },
            local,
            remote_dir: "/fixture".into(),
            name: "fixture.txt".into(),
        };
        app.transfer.job = Some(start_job(ctl, endpoint, offer));
        app.transfer_details();

        let request = peer.next().await;
        assert_eq!(request["method"], "com.superlogical.terminal.list_dir");
        peer.answer(&request, json!({"status":"ok","entries":[],"truncated":false})).await;
        let request = peer.next().await;
        assert_eq!(request["method"], "block_creator.list");
        peer.answer(&request, json!({"creators":[{"flavors":[{"flavor":fs_transfer::FLAVOR}]}]})).await;
        let request = peer.next().await;
        assert_eq!(request["method"], "session.new_block");
        peer.answer(&request, json!({"block_id":"block:fixture","revision":1})).await;
        let begin = peer.next().await;
        assert_eq!(begin["method"], "com.superlogical.fs.upload_begin");
        assert!(app.transfer.job.as_ref().unwrap().can_cancel());
        let render = |app: &mut App| {
            let Some(Overlay::Transfer(panel)) = &mut app.overlay else { panic!("expected transfer details") };
            let mut frame = Frame::new(cols, rows);
            panel.draw(&mut frame, Rect { x: 0, y: 0, w: cols, h: rows }, &app.transfer, "fixture");
            (0..rows)
                .map(|y| (0..cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
        };
        let grid = render(&mut app);
        assert!(grid.iter().any(|row| row.contains("x cancel  ·  Esc return")), "{grid:?}");

        peer.answer(&begin, json!({"ticket":"BwcHBwcHBwcHBwcHBwcHBw","path":"/fixture"})).await;
        let (stream, _) = listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let mut socket = tokio_tungstenite::accept_hdr_async(stream, |request: &Request, mut response: Response| {
            assert_eq!(request.uri().path(), "/api/data");
            let offered = request.headers()["Sec-WebSocket-Protocol"].clone();
            assert_eq!(offered, rex_core::data::BYTES_SUBPROTOCOL);
            response.headers_mut().insert("Sec-WebSocket-Protocol", offered);
            Ok(response)
        })
        .await
        .unwrap();
        let Some(Ok(Message::Binary(hello))) = socket.next().await else { panic!("expected fixture data HELLO") };
        assert_eq!(hello.len(), 17);
        assert_eq!(hello[0], 0x01);
        assert_eq!(&hello[1..], &[7; 16]);
        let mut welcome = vec![0x81];
        welcome.extend([9; 16]);
        welcome.extend([0; 3]);
        welcome.extend(0u32.to_le_bytes());
        welcome.extend(1u64.to_le_bytes());
        socket.send(Message::binary(welcome)).await.unwrap();
        let mut saw_archive = false;
        loop {
            match socket.next().await {
                Some(Ok(Message::Binary(bytes))) if bytes.is_empty() => break,
                Some(Ok(Message::Binary(_))) => saw_archive = true,
                other => panic!("expected archive data and an end marker, got {other:?}"),
            }
        }
        assert!(saw_archive);
        app.poll_transfer().await;
        let job = app.transfer.job.as_ref().expect("the normal close is still held");
        assert!(job.commit.started());
        assert!(job.stop.is_some(), "commit, not loss of the stop sender, must hide cancel");
        assert!(!job.task.is_finished());
        let grid = render(&mut app);
        assert!(grid.iter().any(|row| row.contains("Esc return")), "{grid:?}");
        assert!(!grid.iter().any(|row| row.contains("x cancel")), "{grid:?}");
        app.render_to(&mut Vec::new()).unwrap();
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.overlay.is_none());
        assert!(app.transfer.running());

        socket.send(Message::Close(Some(CloseFrame { code: CloseCode::Normal, reason: "".into() }))).await.unwrap();
        let close = peer.next().await;
        assert_eq!(close["method"], "block.close");
        assert_eq!(close["payload"], json!({"session_id":"alloc","block_id":"block:fixture"}));
        peer.answer(&close, json!({"block_id":"block:fixture","revision":1})).await;
        while app.transfer.running() {
            app.poll_transfer().await;
            tokio::task::yield_now().await;
        }
        assert_eq!(app.transfer.report.as_ref().unwrap().text(), "Upload complete. Saved to /fixture/fixture.txt.");
        app.attachment.control().close();
    })
    .await
    .expect("synthetic upload and its cleanup must finish");
}

#[test]
fn paths_keep_spaces_and_reject_traversal() {
    assert_eq!(local_path(Direction::Upload, "/local/a b ").unwrap(), PathBuf::from("/local/a b "));
    assert!(local_path(Direction::Download, "relative/folder").is_err());
    assert!(local_path(Direction::Upload, "/").is_err());
    assert!(local_path(Direction::Upload, "/local/../elsewhere").is_err());
    assert!(local_path(Direction::Upload, "/local/bad\nname").is_err());
    assert_eq!(remote_path("./artifacts", Some("/server/project")).unwrap(), "/server/project/artifacts");
    assert_eq!(remote_path(".", Some("/server/project")).unwrap(), "/server/project");
    assert_eq!(remote_path("/server//build", Some("/wrong")).unwrap(), "/server/build");
    assert!(remote_path("artifact", None).is_err());
    assert!(remote_path("../artifact", Some("/server/project")).is_err());
    assert!(remote_path("/server/../artifact", None).is_err());
    assert!(remote_path(r"/server/..\artifact", None).is_err());
}

#[test]
fn uploads_refuse_conflicts_and_inconclusive_listings() {
    let listing = |entries, truncated| json!({"status":"ok", "entries":entries, "truncated":truncated});
    assert!(check_conflict(&listing(json!([{"name":"Artifact"}]), false), "artifact").is_err());
    assert!(check_conflict(&listing(json!([{"name":"artifact-old"}]), false), "artifact").is_ok());
    assert!(check_conflict(&listing(json!([]), true), "artifact").is_err());
    assert!(check_conflict(&listing(json!([{}]), false), "artifact").is_err());
    assert!(check_conflict(&json!({"status":"denied","entries":[],"truncated":false}), "artifact").is_err());
}

fn press(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    app.on_input(Received {
        input: Input::Key(KeyEvent::new(code, mods), KeyInfo::default()),
        workspace: app.display.workspace(),
        target: app.display.target(),
    });
}

fn paste(app: &mut App, text: &str) {
    app.on_input(Received {
        input: Input::Event(crossterm::event::Event::Paste(text.into())),
        workspace: app.display.workspace(),
        target: app.display.target(),
    });
}

async fn confirmation() -> (App, Peer) {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
    let (ctl, _events) = connected.unwrap();
    let (data_tx, _data) = rex_core::stream::bounded_channel();
    let (msg_tx, _msgs) = mpsc::unbounded_channel();
    let view = json!({"session_id":"alloc", "label":"fixture", "active_window_id":"win",
    "windows":[{"window_id":"win","focused_block_id":"left","layers":[{"blocks":[
        {"block_id":"left","creator_name":"com.superlogical.terminal","flavor":"com.superlogical.terminal.shell","owner":"fixture"},
        {"block_id":"right","creator_name":"com.superlogical.terminal","flavor":"com.superlogical.terminal.shell","owner":"fixture"}
    ]}]}]});
    let mut app = App::new(endpoint, ctl, "alloc".into(), (1, view), (88, 24), data_tx, msg_tx);
    app.render_to(&mut Vec::new()).unwrap();
    press(&mut app, KeyCode::Char(']'), KeyModifiers::CONTROL);
    press(&mut app, KeyCode::Char('D'), KeyModifiers::SHIFT);
    paste(&mut app, "/local/downloads");
    press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    // A view update may move focus even while the path form is open.
    let mut incoming = app.attachment.raw_view().clone();
    incoming["windows"][0]["focused_block_id"] = json!("right");
    app.on_view(1, incoming);
    answer_program_status(&mut peer, "alloc", &["left", "right"]).await;
    paste(&mut app, "build/item");
    press(&mut app, KeyCode::Enter, KeyModifiers::NONE);

    let request = peer.next().await;
    assert_eq!(request["method"], "block_creator.list");
    peer.answer(&request, json!({"creators":[{"flavors":[{"flavor":fs_transfer::FLAVOR}]}]})).await;
    let request = peer.next().await;
    assert_eq!(request["method"], "com.superlogical.terminal.process");
    assert_eq!(request["payload"]["block_id"], "left");
    peer.answer(&request, json!({"child":{"name":"sh","cwd":"/server/left"}})).await;
    while !matches!(app.overlay, Some(Overlay::Transfer(Panel::Confirm(..)))) {
        app.poll_transfer().await;
        tokio::task::yield_now().await;
    }
    if let Some(Overlay::Transfer(Panel::Confirm(offer, _))) = &app.overlay {
        assert_eq!(offer.remote_path(), "/server/left/build/item");
    }
    (app, peer)
}

#[tokio::test]
async fn a_transfer_needs_confirmation_on_the_painted_panel() {
    tokio::time::timeout(Duration::from_secs(5), async {
        use crate::app::tests::{host_bytes, host_reader};
        let (mut app, mut peer) = confirmation().await;
        // Start the reader on the previous screen, not on the new confirmation.
        let confirm = app.overlay.take();
        let (mut reader, mut host) = host_reader(&mut app);
        app.overlay = confirm;
        assert!(app.display.target().layout_epoch().is_some());
        host_bytes(&mut app, &mut reader, &mut host, b"y", 1).await;
        assert!(!app.transfer.running());
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.display.target(), InputTarget::Pane(Some(1)));
        host_bytes(&mut app, &mut reader, &mut host, b"\x1b[200~y\x1b[201~\r", 2).await;
        assert!(!app.transfer.running());
        host_bytes(&mut app, &mut reader, &mut host, b"y", 1).await;
        assert!(app.transfer.running());
        press(&mut app, KeyCode::Char(']'), KeyModifiers::CONTROL);
        press(&mut app, KeyCode::Char('g'), KeyModifiers::NONE);
        assert!(app.host_picker.is_none());
        assert!(matches!(app.overlay, Some(Overlay::Transfer(Panel::Details(_)))));
        let request = peer.next().await;
        assert_eq!(request["method"], "block_creator.list");
        peer.answer(&request, json!({"creators":[]})).await;
        while app.transfer.running() {
            app.poll_transfer().await;
            tokio::task::yield_now().await;
        }
        assert!(app.transfer.report.as_ref().unwrap().text().contains("doesn't offer file copying"));
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancelling_or_losing_connection_before_confirmation_sends_no_mutation() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for disconnect in [false, true] {
            let (mut app, mut peer) = confirmation().await;
            app.render_to(&mut Vec::new()).unwrap();
            if disconnect {
                app.on_lost("fixture connection lost".into());
            } else {
                press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
            }
            assert!(app.overlay.is_none());
            assert!(!app.transfer.running());
            assert!(tokio::time::timeout(Duration::from_millis(75), peer.next()).await.is_err());
            app.attachment.control().close();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_stop_before_commit_cancels_the_stream() {
    for (stop, expected) in [(Stop::Cancel, "cancelled"), (Stop::Disconnect, "stopped: disconnected")] {
        let commit = TransferCommit::default();
        let (tx, rx) = oneshot::channel();
        tx.send(stop).unwrap();
        let outcome = settle(pending(), rx, Direction::Upload, &commit).await;
        assert!(commit.cancelled());
        let report = Report { direction: Direction::Upload, outcome, destination: "/server/artifact".into() };
        assert_eq!(report.summary(), format!("Upload {expected}"));
    }
}

#[test]
fn results_distinguish_success_refusal_before_commit_and_uncertain_or_partial_writes() {
    let report = |result, committed| Report {
        direction: Direction::Upload,
        outcome: classify(Some(result), None, Direction::Upload, committed),
        destination: "/server/artifact".into(),
    };
    assert_eq!(
        report(Ok("Saved to /server/artifact.".into()), true).text(),
        "Upload complete. Saved to /server/artifact."
    );
    let refused = report(Err(anyhow!("destination exists")), false).text();
    assert!(refused.starts_with("Upload failed. destination exists"));
    let partial = report(Err(anyhow!("disk full")), true).text();
    assert!(partial.contains("disk full"));
    assert!(partial.contains("Check /server/artifact for partial changes"));
    let unknown = report(Err(fs_transfer::OutcomeUnknown("lost".into()).into()), true).text();
    assert!(unknown.starts_with("Upload outcome unknown."));
    assert!(unknown.contains("Rex may have written to /server/artifact"));
}
