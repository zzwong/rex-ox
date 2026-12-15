use super::{
    test_peer::Peer,
    tests::{answer_program_status, host_reader},
    *,
};
use tokio::net::TcpListener;

const PASTE: &[u8] = b"\x1b[200~queued text\x1b[201~";
const REFUSAL: &str = "Paste not sent. The connection changed. Paste again.";

fn view(revision: u64, focused: &str) -> Value {
    json!({"session_id":"s", "revision":revision, "active_window_id":"w", "windows":[{
        "window_id":"w", "focused_block_id":focused, "layers":[{"kind":"tiled",
            "layout":{"split":{"direction":"horizontal", "ratio":0.5,
                "before":{"block_id":"a"}, "after":{"block_id":"b"}}},
            "blocks":[{"block_id":"a", "owner":"fixture"}, {"block_id":"b", "owner":"fixture"}]
        }]
    }]})
}

struct Fixture {
    app: App,
    listener: TcpListener,
    events: mpsc::UnboundedReceiver<control::Event>,
    msgs: mpsc::UnboundedReceiver<AppMsg>,
    reader: input::Reader,
    host: std::io::PipeWriter,
}

impl Fixture {
    async fn connect() -> (Self, Peer) {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
        let (ctl, events) = connected.unwrap();
        let (msg_tx, msgs) = mpsc::unbounded_channel();
        let mut app =
            App::new(endpoint, ctl, "s".into(), (1, view(1, "a")), (80, 24), stream::bounded_channel().0, msg_tx);
        for block in ["a", "b"] {
            install_fixture_stream(&mut app, block);
        }
        let (reader, host) = host_reader(&mut app);
        answer_sizes(&mut peer).await;
        (Self { app, listener, events, msgs, reader, host }, peer)
    }

    async fn paste(&mut self) -> Received {
        self.host.write_all(PASTE).unwrap();
        let received = self.reader.recv().await.unwrap();
        assert_eq!(received.input, Input::Event(Event::Paste("queued text".into())));
        received
    }

    async fn recover_with_focus_on_b(&mut self, first: Peer) -> Peer {
        drop(first);
        let lost = self.events.recv().await.unwrap();
        assert!(matches!(lost, control::Event::Lost(_)));
        assert!(self.app.on_control(lost).is_none());
        let mut peer = Peer::accept(&self.listener, 27, true).await;
        let back = self.events.recv().await.unwrap();
        assert!(matches!(back, control::Event::Back { connection: 2, resumed: true }));
        assert!(self.app.on_control(back).is_none());
        let read = peer.next().await;
        assert_eq!(read["method"], "session.view");
        peer.answer(&read, view(2, "b")).await;
        assert!(self.app.deliver_msg(self.msgs.recv().await.unwrap(), &mut self.events).is_none());
        answer_program_status(&mut peer, "s", &["a", "b"]).await;
        self.app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(self.app.display.displayed(), Some(2));
        assert_eq!(self.app.focused_block().as_deref(), Some("b"));
        answer_sizes(&mut peer).await;
        peer
    }
}

async fn answer_sizes(peer: &mut Peer) {
    let mut blocks = HashSet::from(["a", "b"]);
    for _ in 0..2 {
        let req = peer.next().await;
        assert_eq!(req["method"], "block.method");
        assert_eq!(req["payload"]["method"], "resize");
        assert!(blocks.remove(req["payload"]["block_id"].as_str().unwrap()));
        peer.answer(&req, json!({})).await;
    }
}

async fn assert_no_pane_input(peer: &mut Peer) {
    // Keep the payload in the failure so the test identifies any wrong destination.
    if let Ok(request) = tokio::time::timeout(Duration::from_millis(75), peer.next()).await {
        panic!("unexpected pane input: {}", request["payload"]);
    }
}

#[tokio::test]
async fn queued_paste_is_not_sent_to_the_pane_focused_after_reconnect() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (mut fixture, first) = Fixture::connect().await;
        assert_eq!(fixture.app.focused_block().as_deref(), Some("a"));
        let held = fixture.paste().await;
        assert_eq!(held.target, InputTarget::Layout { connection: 1, epoch: fixture.app.display.epoch() });
        let mut peer = fixture.recover_with_focus_on_b(first).await;
        assert!(fixture.app.on_input(held).is_none());
        assert_no_pane_input(&mut peer).await;
        fixture.app.render_to(&mut Vec::new()).unwrap();
        let frame = fixture.app.prev.as_ref().unwrap();
        let status: String = (0..frame.cols).map(|x| frame.get(x, frame.rows - 1).unwrap().text.as_str()).collect();
        assert!(status.contains(REFUSAL), "{status}");

        let retry = fixture.paste().await;
        assert_eq!(retry.target.connection(), Some(2));
        assert!(fixture.app.on_input(retry).is_none());
        let write = peer.next().await;
        assert_eq!(write["method"], "block.method");
        assert_eq!(
            write["payload"],
            json!({"session_id":"s", "block_id":"b", "method":"write", "args":{"data":"queued text"}})
        );
        peer.answer(&write, json!({})).await;
        assert_eq!(fixture.app.status.as_deref(), None);
        assert_no_pane_input(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bracketed_paste_split_across_reconnect_is_refused() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (mut fixture, first) = Fixture::connect().await;
        // The leading key acknowledges the pipe read containing the opening marker.
        fixture.host.write_all(b"x\x1b[200~split ").unwrap();
        let key = fixture.reader.recv().await.unwrap();
        assert!(matches!(key.input, Input::Key(key, _) if key.code == KeyCode::Char('x')));
        assert_eq!(key.target.connection(), Some(1));

        let mut peer = fixture.recover_with_focus_on_b(first).await;
        fixture.host.write_all(b"text\x1b[201~").unwrap();
        let split = fixture.reader.recv().await.unwrap();
        assert_eq!(split.input, Input::Event(Event::Paste("split text".into())));
        assert_eq!(split.target, InputTarget::Pane(None));
        assert!(fixture.app.on_input(split).is_none());
        assert_no_pane_input(&mut peer).await;
        assert_eq!(fixture.app.status.as_deref(), Some(REFUSAL));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn current_paste_reaches_the_focused_pane_in_order_with_keys_from_the_same_read() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (mut fixture, first) = Fixture::connect().await;
        let mut peer = fixture.recover_with_focus_on_b(first).await;
        fixture.host.write_all(b"x\x1b[200~current text\x1b[201~y").unwrap();
        for _ in 0..3 {
            let received = fixture.reader.recv().await.unwrap();
            assert_eq!(received.target.connection(), Some(2));
            assert!(fixture.app.on_input(received).is_none());
        }
        let first = peer.next().await;
        assert_eq!(first["method"], "client.key");
        assert_eq!(first["payload"]["key"]["text"], "x");
        peer.answer(&first, json!({"handled": true})).await;
        let paste = peer.next().await;
        assert_eq!(paste["method"], "block.method");
        assert_eq!(
            paste["payload"],
            json!({
                "session_id":"s", "block_id":"b", "method":"write", "args":{"data":"current text"}
            })
        );
        peer.answer(&paste, json!({})).await;
        let last = peer.next().await;
        assert_eq!(last["method"], "client.key");
        assert_eq!(last["payload"]["key"]["text"], "y");
        peer.answer(&last, json!({"handled": true})).await;
        assert_no_pane_input(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn paste_without_a_connection_stamp_does_not_reach_a_live_pane() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (mut fixture, mut peer) = Fixture::connect().await;
        fixture.app.display.clear_pane_target();
        let held = fixture.paste().await;
        assert_eq!(held.target, InputTarget::Pane(None));
        fixture.app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(fixture.app.display.displayed(), Some(1));
        assert!(fixture.app.on_input(held).is_none());
        assert_eq!(fixture.app.status.as_deref(), Some(REFUSAL));
        assert_no_pane_input(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn queued_paste_still_edits_an_open_prompt_after_reconnect() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (mut fixture, first) = Fixture::connect().await;
        let held = fixture.paste().await;
        assert_eq!(held.target.connection(), Some(1));
        let mut peer = fixture.recover_with_focus_on_b(first).await;
        fixture
            .app
            .show_overlay(Overlay::Prompt { kind: PromptKind::rename(&fixture.app, 2, None), text: "lab ".into() });
        fixture.app.render_to(&mut Vec::new()).unwrap();
        assert!(fixture.app.on_input(held).is_none());
        assert!(matches!(&fixture.app.overlay, Some(Overlay::Prompt { text, .. }) if text == "lab queued text"));
        assert_no_pane_input(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rename_draft_cannot_follow_a_reconnected_session() {
    tokio::time::timeout(Duration::from_secs(8), async {
        for shortcut in ['$', ','] {
            let (mut fixture, first) = Fixture::connect().await;
            tests::prefix(&mut fixture.app);
            tests::key(&mut fixture.app, KeyCode::Char(shortcut), KeyModifiers::NONE);
            assert!(matches!(fixture.app.overlay, Some(Overlay::Prompt { .. })));
            let mut peer = fixture.recover_with_focus_on_b(first).await;
            tests::key(&mut fixture.app, KeyCode::Enter, KeyModifiers::NONE);
            assert!(fixture.app.overlay.is_none());
            tests::no_request(&mut peer).await;
        }
    })
    .await
    .unwrap();
}
