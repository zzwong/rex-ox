use std::time::Duration;

use futures::{SinkExt, StreamExt, channel::oneshot};
use gpui_kit::TestApp;
use serde_json::{Value, json};
use tokio::{net::TcpListener, runtime::Runtime, sync::mpsc};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::workspace::tests::{
    TestPeer, accept_test_peer, accept_test_terminal_generation, connect_test_peer, install_test_terminal_control,
    with_test_clipboard_workspace,
};

const UPLOAD: &str = "com.superlogical.terminal.upload_begin";
type Reply = oneshot::Sender<anyhow::Result<Option<Vec<PathBuf>>>>;

struct Fixture {
    window: WindowHandle<Workspace>,
    rt: Runtime,
    listener: TcpListener,
    peer: TestPeer,
    events: mpsc::UnboundedReceiver<control::Event>,
    file: PathBuf,
}

impl Fixture {
    fn open(&self, app: &mut TestApp) -> Reply {
        let (reply, chosen) = oneshot::channel();
        app.update(|cx| {
            self.window
                .update(cx, |ws, _, cx| ws.choose_insert_files(|_| async { chosen.await.unwrap() }, cx))
                .unwrap();
        });
        app.run_until_parked();
        reply
    }

    fn select(&self, reply: Reply, app: &mut TestApp) {
        reply.send(Ok(Some(vec![self.file.clone()]))).unwrap();
        app.run_until_parked();
    }

    fn assert_stopped(&mut self, app: &mut TestApp) {
        app.update(|cx| {
            let ws = self.window.read(cx).unwrap();
            assert!(ws.file_choice.is_none());
            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), STOPPED);
        });
        self.assert_quiet();
    }

    fn assert_quiet(&mut self) {
        self.rt.block_on(assert_quiet(&mut self.peer, &self.listener));
    }
}

async fn assert_quiet(peer: &mut TestPeer, listener: &TcpListener) {
    tokio::select! {
        biased;
        request = peer.next() => panic!("unexpected control frame: {request:?}"),
        stream = listener.accept() => panic!("unexpected new connection: {stream:?}"),
        () = tokio::time::sleep(Duration::from_millis(100)) => {},
    }
}

fn with_fixture(name: &str, test: impl FnOnce(&mut Fixture, &mut TestApp)) {
    with_test_clipboard_workspace(module_path!(), name, |window, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
        let (listener, ctl, events, peer) = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (ctl, events, peer) = connect_test_peer(&listener).await;
            (listener, ctl, events, peer)
        });
        app.update(|cx| {
            window
                .update(cx, |ws, _, _| {
                    crate::workspace::tests::point_test_root_at(
                        ws,
                        format!("http://{}", listener.local_addr().unwrap()),
                    );
                    install_test_terminal_control(ws, ctl, rt.handle().clone(), |error| panic!("{error}"));
                    let mut snapshot = ws.snapshot().raw().clone();
                    let blocks = snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap();
                    blocks[0]["owner"] = json!("fixture");
                    let mut b2 = blocks[0].clone();
                    b2["block_id"] = json!("b2");
                    blocks.push(b2);
                    crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    for block in ["b1", "b2"] {
                        ws.streams.insert(block.to_owned(), tokio::sync::watch::channel(()).0.into());
                    }
                })
                .unwrap();
        });
        let file = PathBuf::from(std::env::var_os("HOME").unwrap()).join("selection.txt");
        std::fs::write(&file, b"selected fixture").unwrap();
        test(&mut Fixture { window, rt, listener, peer, events, file }, app);
    });
}

#[::core::prelude::v1::test]
fn a_chooser_cannot_survive_visiting_another_pane_and_returning() {
    with_fixture("a_chooser_cannot_survive_visiting_another_pane_and_returning", |fixture, app| {
        let reply = fixture.open(app);
        app.update(|cx| {
            fixture
                .window
                .update(cx, |ws, _, _| {
                    for block in ["b2", "b1"] {
                        let mut view = ws.snapshot().raw().clone();
                        view["windows"][0]["focused_block_id"] = json!(block);
                        view["revision"] = json!(ws.view_floor() + 1);
                        ws.on_view(view);
                        assert_eq!(ws.chosen_pane(), Some(block));
                    }
                })
                .unwrap();
        });
        fixture.select(reply, app);
        fixture.assert_stopped(app);
    });
}

#[::core::prelude::v1::test]
fn moving_during_file_inspection_stops_the_insert() {
    with_fixture("moving_during_file_inspection_stops_the_insert", |fixture, app| {
        // Occupy the blocking worker so the inspection can't finish before the focus change.
        let (unblock, blocked) = std::sync::mpsc::channel();
        let _guard = fixture.rt.spawn_blocking(move || blocked.recv());
        let reply = fixture.open(app);
        fixture.select(reply, app);
        app.update(|cx| {
            fixture
                .window
                .update(cx, |ws, _, _| {
                    assert!(ws.file_choice.is_some());
                    ws.selecting_focus();
                })
                .unwrap();
        });
        unblock.send(()).unwrap();
        let stopped = (0..100).any(|_| {
            app.run_until_parked();
            let stopped = app.update(|cx| fixture.window.read(cx).unwrap().file_choice.is_none());
            if !stopped {
                std::thread::sleep(Duration::from_millis(20));
            }
            stopped
        });
        assert!(stopped, "file inspection did not finish");
        fixture.assert_stopped(app);
    });
}

#[::core::prelude::v1::test]
fn a_chooser_cannot_follow_the_window_to_another_host() {
    with_fixture("a_chooser_cannot_follow_the_window_to_another_host", |fixture, app| {
        let reply = fixture.open(app);
        let (other, ctl, mut peer) = fixture.rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (ctl, _, peer) = connect_test_peer(&listener).await;
            (listener, ctl, peer)
        });
        let server = format!("http://{}", other.local_addr().unwrap());
        let old_root = app.update(|cx| {
            fixture
                .window
                .update(cx, |ws, window, cx| {
                    let origin = cx.entity();
                    let pending = ws.file_choice.take();
                    let rt = ws.rt.clone();
                    window.replace_root(cx, move |window, cx| {
                        let mut replacement = Workspace::build_base(
                            rt.clone(),
                            "local-fixture".into(),
                            server,
                            Default::default(),
                            false,
                            false,
                            window,
                            cx,
                        );
                        install_test_terminal_control(&mut replacement, ctl, rt, |error| panic!("{error}"));
                        replacement.file_choice = pending;
                        replacement
                    });
                    origin
                })
                .unwrap()
        });
        fixture.select(reply, app);
        fixture.assert_stopped(app);
        fixture.rt.block_on(assert_quiet(&mut peer, &other));
        drop(old_root);
    });
}

#[::core::prelude::v1::test]
fn a_chooser_cannot_follow_a_reconnect() {
    with_fixture("a_chooser_cannot_follow_a_reconnect", |fixture, app| {
        let reply = fixture.open(app);
        fixture.peer = fixture.rt.block_on(async {
            fixture.peer.send(Message::Close(None)).await.unwrap();
            let peer = accept_test_peer(&fixture.listener, true).await;
            assert!(matches!(fixture.events.recv().await, Some(control::Event::Lost(_))));
            assert!(matches!(fixture.events.recv().await, Some(control::Event::Back { .. })));
            peer
        });
        app.update(|cx| {
            fixture.window.update(cx, |ws, _, _| accept_test_terminal_generation(ws, true)).unwrap();
        });
        fixture.select(reply, app);
        fixture.assert_stopped(app);
    });
}

#[::core::prelude::v1::test]
fn a_chooser_cannot_complete_after_the_window_closes() {
    with_fixture("a_chooser_cannot_complete_after_the_window_closes", |fixture, app| {
        let reply = fixture.open(app);
        // Keep the entity alive so only the window's lifetime can reject it.
        let root = app.update(|cx| {
            fixture
                .window
                .update(cx, |_, window, cx| {
                    window.remove_window();
                    cx.entity()
                })
                .unwrap()
        });
        app.run_until_parked();
        app.update(|cx| assert!(fixture.window.read(cx).is_err()));
        fixture.select(reply, app);
        fixture.assert_quiet();
        drop(root);
    });
}

#[::core::prelude::v1::test]
fn a_second_chooser_replaces_the_first_but_can_send_its_own_selection() {
    with_fixture("a_second_chooser_replaces_the_first_but_can_send_its_own_selection", |fixture, app| {
        let first = fixture.open(app);
        let second = fixture.open(app);
        fixture.select(first, app);
        fixture.assert_quiet();
        fixture.select(second, app);
        let request = (0..100)
            .find_map(|_| {
                app.run_until_parked();
                fixture.rt.block_on(async {
                    let msg =
                        tokio::time::timeout(Duration::from_millis(20), fixture.peer.next()).await.ok()??.unwrap();
                    Some(serde_json::from_str::<Value>(&msg.into_text().unwrap()).unwrap())
                })
            })
            .expect("second chooser did not reserve the selection");
        assert_eq!(request["method"], UPLOAD);
        assert_eq!(request["payload"]["block_id"], "b1");
        assert_eq!(request["payload"]["args"]["name"], "selection.txt");
        fixture.assert_quiet();
    });
}
