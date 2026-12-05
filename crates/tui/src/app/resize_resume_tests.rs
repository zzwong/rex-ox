use super::{
    test_peer::Peer,
    tests::{answer_program_status, expect_block_method, no_request},
    *,
};

fn view(revision: u64, split: bool) -> Value {
    let a = json!({"block_id":"a", "owner":"fixture"});
    let b = json!({"block_id":"b", "owner":"fixture"});
    let (layout, blocks) = if split {
        (
            json!({"split":{"direction":"horizontal", "ratio":0.5,
                "before":{"block_id":"a"}, "after":{"block_id":"b"}}}),
            vec![a, b],
        )
    } else {
        (json!({"block_id":"a"}), vec![a])
    };
    json!({"session_id":"s", "revision":revision, "active_window_id":"w", "windows":[{
        "window_id":"w", "focused_block_id":"a", "layers":[{"kind":"tiled", "layout":layout, "blocks":blocks}]
    }]})
}

fn paint(app: &mut App) {
    app.render_to(&mut Vec::new()).unwrap();
}

async fn expect_size(peer: &mut Peer, columns: u16, rows: u16) {
    expect_block_method(peer, "a", "resize", json!({"columns":columns, "rows":rows})).await;
}

async fn expect_drawn_sizes(app: &App, peer: &mut Peer) {
    let mut expected: HashMap<_, _> = app.placement.panes().map(|(block, rect)| (block.as_str(), *rect)).collect();
    assert_eq!(expected.len(), 2);
    for _ in 0..2 {
        let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.expect("a drawn pane must size");
        let block = request["payload"]["block_id"].as_str().unwrap();
        let rect = expected.remove(block).expect("one request per visible terminal");
        assert_eq!(request["method"], "block.method");
        assert_eq!(
            request["payload"],
            json!({"session_id":"s", "block_id":block,"method":"resize","args":{"columns":rect.w,"rows":rect.h}})
        );
        peer.answer(&request, json!({})).await;
    }
}

struct Fixture {
    app: App,
    listener: tokio::net::TcpListener,
    events: mpsc::UnboundedReceiver<control::Event>,
    msgs: mpsc::UnboundedReceiver<AppMsg>,
    split: bool,
}

impl Fixture {
    async fn new(split: bool) -> (Self, Peer) {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
        let (ctl, events) = connected.unwrap();
        let (data_tx, _data) = stream::bounded_channel();
        let (msg_tx, msgs) = mpsc::unbounded_channel();
        let mut app = App::new(endpoint, ctl, "s".into(), (1, view(1, split)), (80, 24), data_tx, msg_tx);
        Self::install_streams(&mut app, split);
        paint(&mut app);
        if split {
            expect_drawn_sizes(&app, &mut peer).await;
        } else {
            expect_size(&mut peer, 80, 23).await;
        }
        (Self { app, listener, events, msgs, split }, peer)
    }

    fn install_streams(app: &mut App, split: bool) {
        install_fixture_stream(app, "a");
        if split {
            install_fixture_stream(app, "b");
        }
    }

    async fn lose(&mut self, peer: Peer) {
        drop(peer);
        let lost = self.events.recv().await.unwrap();
        assert!(matches!(lost, control::Event::Lost(_)));
        self.app.on_control(lost);
    }

    async fn recover(&mut self, resumed: bool) -> Peer {
        let mut peer = Peer::accept(&self.listener, 27, resumed).await;
        let back = self.events.recv().await.unwrap();
        assert!(matches!(back, control::Event::Back { connection: 2, resumed: r } if r == resumed));
        self.app.on_control(back);
        let request = peer.next().await;
        assert_eq!(request["method"], if resumed { "session.view" } else { "session.attach" });
        paint(&mut self.app);
        assert_eq!(self.app.display.displayed(), None);
        no_request(&mut peer).await;

        let shown = view(2, self.split);
        peer.answer(&request, if resumed { shown } else { json!({"view":shown}) }).await;
        assert!(self.app.deliver_msg(self.msgs.recv().await.unwrap(), &mut self.events).is_none());
        answer_program_status(&mut peer, "s", if self.split { &["a", "b"] } else { &["a"] }).await;
        paint(&mut self.app);
        assert_eq!(self.app.display.displayed(), Some(2));
        peer
    }

    fn resize(&mut self) {
        self.app.on_resize(96, 15);
        paint(&mut self.app);
    }

    async fn expect_no_more_sizes(&mut self, peer: &mut Peer) {
        paint(&mut self.app);
        no_request(peer).await;
    }
}

#[tokio::test]
async fn resize_discarded_by_the_old_peer_is_sent_after_resume() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (mut fixture, mut peer) = Fixture::new(false).await;
        fixture.resize();
        // The socket still appeared live when the frame was drawn, but the peer never applied this resize.
        let discarded = peer.next().await;
        assert_eq!(discarded["method"], "block.method");
        assert_eq!(discarded["payload"]["method"], "resize");
        assert_eq!(discarded["payload"]["args"], json!({"columns":96, "rows":14}));
        fixture.lose(peer).await;
        let mut peer = fixture.recover(true).await;
        expect_size(&mut peer, 96, 14).await;
        fixture.expect_no_more_sizes(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn resize_drawn_while_offline_waits_for_the_resumed_view() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (mut fixture, peer) = Fixture::new(false).await;
        fixture.lose(peer).await;
        fixture.resize();
        assert_eq!(fixture.app.display.displayed(), None);
        let mut peer = fixture.recover(true).await;
        expect_size(&mut peer, 96, 14).await;
        fixture.expect_no_more_sizes(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn resume_and_fresh_reattach_size_each_drawn_terminal_once_without_a_grid_change() {
    tokio::time::timeout(Duration::from_secs(8), async {
        for resumed in [true, false] {
            let (mut fixture, peer) = Fixture::new(true).await;
            fixture.lose(peer).await;
            let mut peer = fixture.recover(resumed).await;
            expect_drawn_sizes(&fixture.app, &mut peer).await;
            fixture.expect_no_more_sizes(&mut peer).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn connected_resize_is_sent_once() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (mut fixture, mut peer) = Fixture::new(false).await;
        fixture.resize();
        expect_size(&mut peer, 96, 14).await;
        fixture.expect_no_more_sizes(&mut peer).await;
    })
    .await
    .unwrap();
}
