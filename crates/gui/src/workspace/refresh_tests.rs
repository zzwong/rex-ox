use std::time::Duration;

use futures::{SinkExt, StreamExt};
use gpui_kit::TestApp;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use super::{
    file_transfer::Unavailable,
    tests::{
        TestPeer, connect_test_peer, install_test_terminal_control, show_test_snapshot, with_test_clipboard_workspace,
    },
    *,
};

const WAIT: Duration = Duration::from_secs(2);

struct Fixture {
    rt: tokio::runtime::Runtime,
    ctl: Control,
    peer: TestPeer,
    messages: mpsc::UnboundedReceiver<Msg>,
    handle: WindowHandle<Workspace>,
    workspace: Entity<Workspace>,
}

impl Fixture {
    fn open(handle: WindowHandle<Workspace>, app: &mut TestApp) -> Self {
        Self::open_with_revision(handle, app, None)
    }

    fn open_with_revision(handle: WindowHandle<Workspace>, app: &mut TestApp, revision: Option<u64>) -> Self {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let (ctl, _events, peer) = match revision {
            None => rt.block_on(connect_test_peer(&listener)),
            Some(revision) => {
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let (control, peer) = rt.block_on(async {
                    tokio::join!(
                        Control::connect(&endpoint),
                        crate::workspace::tests::accept_test_peer_with_revision(&listener, false, revision)
                    )
                });
                let (ctl, events) = control.unwrap();
                (ctl, events, peer)
            }
        };
        let workspace = app.update(|cx| handle.entity(cx).unwrap());
        let messages = app.update(|cx| {
            handle
                .update(cx, |ws, _, _| {
                    install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |e| panic!("{e}"));
                    let mut view = crate::workspace::tests::focused_pane_view("com.superlogical.terminal.shell");
                    view["session_id"] = json!(ws.shown_id());
                    view["windows"][0]["layers"][0]["blocks"][0]["creator_name"] = json!("com.superlogical.terminal");
                    show_test_snapshot(ws, view);
                    let (tx, rx) = mpsc::unbounded_channel();
                    ws.msg_tx = tx;
                    rx
                })
                .unwrap()
        });
        Self { rt, ctl, peer, messages, handle, workspace }
    }

    fn deliver_event(&mut self, app: &mut TestApp, seq: u64, event: Value) {
        let connection = self.ctl.connection();
        app.update(|cx| {
            self.handle
                .update(cx, |ws, window, cx| {
                    ws.on_event(
                        control::Event::Server { connection, seq, event, received_at: Instant::now() },
                        window,
                        cx,
                    );
                })
                .unwrap()
        });
    }

    fn next_request(&mut self) -> Value {
        self.next_request_within(WAIT).expect("expected a request")
    }

    fn next_request_within(&mut self, within: Duration) -> Option<Value> {
        self.rt
            .block_on(async { tokio::time::timeout(within, self.peer.next()).await })
            .ok()
            .map(|frame| serde_json::from_str(frame.unwrap().unwrap().into_text().unwrap().as_str()).unwrap())
    }

    fn expect_quiet(&mut self) {
        if let Some(request) = self.next_request_within(Duration::from_millis(120)) {
            panic!("unexpected request: {request}");
        }
    }

    fn reply(&mut self, request: &Value, seq: u64, payload: Value) {
        self.rt
            .block_on(self.peer.send(Message::text(
                json!({"type":"response","id":request["id"],"seq":seq,"payload":payload}).to_string(),
            )))
            .unwrap();
    }

    fn reply_error(&mut self, request: &Value, seq: u64, code: &str) {
        self.rt
            .block_on(self.peer.send(Message::text(
                json!({"type":"response","id":request["id"],"seq":seq,"error":{"code":code,"message":"fixture refusal"}})
                    .to_string(),
            )))
            .unwrap();
    }

    fn deliver_message(&mut self, app: &mut TestApp) {
        let msg = self
            .rt
            .block_on(async { tokio::time::timeout(WAIT, self.messages.recv()).await })
            .expect("workspace message")
            .expect("workspace channel");
        app.update(|cx| self.workspace.update(cx, |ws, ws_cx| ws.on_msg(msg, ws_cx)));
    }

    fn start_keymap_repair(&mut self, app: &mut TestApp) -> Value {
        app.update(|cx| self.workspace.update(cx, |ws, _| ws.fetch_keymap()));
        let first = self.next_request();
        self.finish_keymap(app, &first, 1, "h1");
        self.deliver_event(
            app,
            2,
            json!({"type":"event_dropped","payload":{"event_type":"keymap_changed","size":70000}}),
        );
        self.next_request()
    }

    fn finish_keymap(&mut self, app: &mut TestApp, request: &Value, seq: u64, hash: &str) {
        self.finish_keymap_with_instance(app, request, seq, hash, "I1");
    }

    fn finish_keymap_with_instance(
        &mut self,
        app: &mut TestApp,
        request: &Value,
        seq: u64,
        hash: &str,
        instance_id: &str,
    ) {
        self.reply(
            request,
            seq,
            json!({
                "config": {"hash": hash, "instance_id": instance_id, "generation": 2, "path": "/lab/init.lua"},
                "bindings": [
                    {"keys": ["ctrl+alt+j"], "action": "client.tab.new", "source": "settings"}
                ],
                "modes": [{"name": "nav"}],
            }),
        );
        self.deliver_message(app);
    }
}

fn keymap_event(hash: &str) -> Value {
    json!({"type":"keymap_changed","payload":{"generation":2,"hash":hash,"instance_id":"I1"}})
}

fn creators_event(generation: u64) -> Value {
    json!({"type":"block_creators_changed","payload":{"generation":generation}})
}

fn creator_list(generation: u64, fs: bool) -> Value {
    let mut flavors = vec![json!({"flavor": "example.lab.pane"})];
    if fs {
        flavors.push(json!({"flavor": rex_core::fs_transfer::FLAVOR}));
    }
    json!({
        "generation": generation,
        "creators": [{"name": "example.lab", "flavors": flavors}],
    })
}

#[::core::prelude::v1::test]
fn keymap_notifications_coalesce_and_keep_active_mode_and_local_override() {
    with_test_clipboard_workspace(
        module_path!(),
        "keymap_notifications_coalesce_and_keep_active_mode_and_local_override",
        |handle, app| {
            let mut f = Fixture::open(handle, app);

            let override_id = app.update(|cx| f.workspace.read(cx).settings.shortcuts[0].id.clone());
            app.update(|cx| {
                f.workspace.update(cx, |ws, _| {
                    let entry = ws.settings.shortcuts.iter_mut().find(|e| e.id == override_id).unwrap();
                    entry.custom_keys = Some(vec!["Ctrl+Alt+J".into()]);
                    ws.fetch_keymap();
                });
            });
            let first = f.next_request();
            assert_eq!(first["method"], "client.keymap");
            f.finish_keymap(app, &first, 1, "h1");
            app.update(|cx| {
                f.workspace.update(cx, |ws, _| {
                    ws.key_state.enter("nav", false);
                    assert_eq!(ws.keymap_request, 1);
                });
            });

            f.deliver_event(app, 2, keymap_event("h2"));
            let change = f.next_request();
            assert_eq!(change["method"], "client.keymap");
            f.deliver_event(app, 3, keymap_event("h2"));
            f.deliver_event(app, 4, keymap_event("h2"));
            f.expect_quiet();
            f.finish_keymap(app, &change, 4, "h2");

            app.update(|cx| {
                f.workspace.update(cx, |ws, _| {
                    let map = ws.server_keymap.as_ref().unwrap();
                    assert_eq!(map.hash, "h2");
                    assert_eq!(map.instance_id, "I1");
                    assert_eq!(ws.keymap_request, 2, "a burst causes one read");
                    assert_eq!(ws.key_state.modes.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["nav"]);
                    assert_eq!(
                        ws.settings.shortcuts.iter().find(|e| e.id == override_id).unwrap().custom_keys,
                        Some(vec!["Ctrl+Alt+J".into()])
                    );
                    let keys = crate::keybind::Keymap::from_server(map, &ws.actions);
                    assert_eq!(
                        keys.chord_command(&crate::keybind::Chord::parse("ctrl+alt+j").unwrap()),
                        Some(Command::NewTab)
                    );
                });
            });

            f.deliver_event(app, 5, keymap_event("h2"));
            f.expect_quiet();
            app.update(|cx| {
                f.workspace.update(cx, |ws, _| {
                    assert_eq!(ws.keymap_request, 2);
                    assert_eq!(ws.server_keymap.as_ref().unwrap().hash, "h2");
                });
            });
        },
    );
}

#[::core::prelude::v1::test]
fn keymap_change_at_the_same_generation_during_a_fetch_causes_one_more_read() {
    with_test_clipboard_workspace(
        module_path!(),
        "keymap_change_at_the_same_generation_during_a_fetch_causes_one_more_read",
        |handle, app| {
            let mut f = Fixture::open(handle, app);
            app.update(|cx| f.workspace.update(cx, |ws, _| ws.fetch_keymap()));
            let first = f.next_request();
            assert_eq!(first["method"], "client.keymap");
            f.finish_keymap(app, &first, 1, "h1");

            f.deliver_event(app, 2, keymap_event("h2"));
            let second = f.next_request();
            assert_eq!(second["method"], "client.keymap");
            f.deliver_event(app, 3, keymap_event("h3"));
            f.expect_quiet();
            f.finish_keymap(app, &second, 2, "h2");
            let third = f.next_request();
            assert_eq!(third["method"], "client.keymap");
            f.finish_keymap(app, &third, 3, "h3");
            app.update(|cx| {
                f.workspace.update(cx, |ws, _| {
                    assert_eq!(ws.server_keymap.as_ref().unwrap().hash, "h3");
                    assert_eq!(ws.keymap_request, 3, "one follow-up after the change mid-fetch");
                });
            });
        },
    );
}

#[::core::prelude::v1::test]
fn keymap_notice_with_new_instance_and_same_hash_causes_one_read() {
    with_test_clipboard_workspace(
        module_path!(),
        "keymap_notice_with_new_instance_and_same_hash_causes_one_read",
        |handle, app| {
            let mut f = Fixture::open(handle, app);
            app.update(|cx| f.workspace.update(cx, |ws, _| ws.fetch_keymap()));
            let first = f.next_request();
            assert_eq!(first["method"], "client.keymap");
            f.finish_keymap(app, &first, 1, "h1");

            f.deliver_event(
                app,
                2,
                json!({"type":"keymap_changed","payload":{"generation":3,"hash":"h1","instance_id":"I2"}}),
            );
            let next = f.next_request();
            assert_eq!(next["method"], "client.keymap");
            f.finish_keymap_with_instance(app, &next, 2, "h1", "I2");
            f.expect_quiet();
            app.update(|cx| {
                f.workspace.update(cx, |ws, _| {
                    let map = ws.server_keymap.as_ref().unwrap();
                    assert_eq!((map.hash.as_str(), map.instance_id.as_str()), ("h1", "I2"));
                    assert_eq!(ws.keymap_request, 2);
                });
            });

            f.deliver_event(
                app,
                3,
                json!({"type":"keymap_changed","payload":{"generation":3,"hash":"h1","instance_id":"I2"}}),
            );
            f.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn creator_notifications_refresh_the_list_and_block_a_missing_creator() {
    with_test_clipboard_workspace(
        module_path!(),
        "creator_notifications_refresh_the_list_and_block_a_missing_creator",
        |handle, app| {
            let mut f = Fixture::open(handle, app);
            app.update(|cx| {
                f.workspace.update(cx, |ws, _| {
                    ws.ensure_creator_list();
                });
            });
            let first = f.next_request();
            assert_eq!(first["method"], "block_creator.list");
            f.deliver_event(app, 1, creators_event(1));
            f.deliver_event(app, 2, creators_event(1));
            f.deliver_event(app, 3, creators_event(1));
            f.expect_quiet();
            f.reply(&first, 3, creator_list(1, true));
            f.deliver_message(app);
            app.update(|cx| {
                f.workspace.update(cx, |ws, _| {
                    assert_eq!(ws.transfer_unavailable(Some("b1")), None);
                });
            });

            f.deliver_event(app, 4, creators_event(1));
            f.expect_quiet();

            // A changed generation reads once and then blocks transfers with a plain sentence.
            f.deliver_event(app, 5, creators_event(2));
            let second = f.next_request();
            assert_eq!(second["method"], "block_creator.list");
            f.reply(&second, 5, creator_list(2, false));
            f.deliver_message(app);
            app.update(|cx| {
                f.handle
                    .update(cx, |ws, window, cx| {
                        assert_eq!(ws.transfer_unavailable(Some("b1")), Some(Unavailable::NoCreator));
                        ws.start_transfer(file_transfer::Direction::Upload, window, cx);
                        assert_eq!(
                            ws.toast.as_ref().map(|t| t.text.as_ref()),
                            Some("This Rex server doesn't offer file copying")
                        );
                    })
                    .unwrap();
            });

            f.deliver_event(
                app,
                6,
                json!({"type":"event_dropped","payload":{"event_type":"block_creators_changed","size":70000}}),
            );
            let gap = f.next_request();
            assert_eq!(gap["method"], "block_creator.list");
        },
    );
}

#[::core::prelude::v1::test]
fn below_r43_uses_creator_changed_and_ignores_the_generation_event() {
    with_test_clipboard_workspace(
        module_path!(),
        "below_r43_uses_creator_changed_and_ignores_the_generation_event",
        |handle, app| {
            let mut f = Fixture::open_with_revision(handle, app, Some(42));
            app.update(|cx| {
                f.workspace.update(cx, |ws, _| {
                    assert_eq!(ws.current_control_revision(), Some(42));
                    ws.ensure_creator_list();
                });
            });
            let first = f.next_request();
            assert_eq!(first["method"], "block_creator.list");
            f.reply(&first, 1, json!({"creators":[]}));
            f.deliver_message(app);
            f.deliver_event(app, 1, creators_event(2));
            f.expect_quiet();
            let creator_changed = json!({"type":"session_event","payload":{
                "session_id":"fixture",
                "event":{"type":"creator_changed","payload":{}}
            }});
            f.deliver_event(app, 2, creator_changed.clone());
            let request = f.next_request();
            assert_eq!(request["method"], "block_creator.list");
            f.reply(&request, 2, json!({"creators":[{"flavors":[{"flavor": rex_core::fs_transfer::FLAVOR}]}]}));
            f.deliver_message(app);
            // Below r43 there is no generation identity, so a later reload event reads again.
            f.deliver_event(app, 3, creator_changed);
            let again = f.next_request();
            assert_eq!(again["method"], "block_creator.list");
        },
    );
}

#[::core::prelude::v1::test]
fn repair_does_not_install_a_keymap_older_than_the_notice() {
    with_test_clipboard_workspace(
        module_path!(),
        "repair_does_not_install_a_keymap_older_than_the_notice",
        |handle, app| {
            let mut f = Fixture::open_with_revision(handle, app, Some(67));
            let repair = f.start_keymap_repair(app);
            f.deliver_event(app, 3, keymap_event("h3"));
            f.reply(
                &repair,
                2,
                json!({
                    "config":{"hash":"h2","instance_id":"I1","generation":2},
                    "bindings":[{"keys":["n"],"action":"client.tab.new"}],
                }),
            );
            f.deliver_message(app);
            app.update(|cx| assert_eq!(f.workspace.read(cx).server_keymap.as_ref().unwrap().hash, "h1"));
            let followup = f.next_request();
            assert_eq!(followup["method"], "client.keymap");
            f.finish_keymap(app, &followup, 3, "h3");
            app.update(|cx| assert_eq!(f.workspace.read(cx).server_keymap.as_ref().unwrap().hash, "h3"));
            f.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn plugin_mid_read() {
    with_test_clipboard_workspace(module_path!(), "plugin_mid_read", |handle, app| {
        let mut f = Fixture::open_with_revision(handle, app, Some(69));
        let repair = f.start_keymap_repair(app);
        f.deliver_event(
            app,
            3,
            json!({"type":"keymap_changed","payload":{"generation":2,"hash":"h2","instance_id":"I2"}}),
        );
        f.finish_keymap(app, &repair, 3, "h1");
        let followup = f.next_request();
        assert_eq!(followup["method"], "client.keymap");
        f.finish_keymap_with_instance(app, &followup, 4, "h2", "I2");
        app.update(|cx| {
            let map = f.workspace.read(cx).server_keymap.as_ref().unwrap();
            assert_eq!((&*map.hash, &*map.instance_id), ("h2", "I2"));
        });
        f.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_repair_matching_the_latest_notice_needs_no_followup() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_repair_matching_the_latest_notice_needs_no_followup",
        |handle, app| {
            let mut f = Fixture::open_with_revision(handle, app, Some(69));
            let repair = f.start_keymap_repair(app);
            f.deliver_event(app, 3, keymap_event("h2"));
            f.deliver_event(app, 4, keymap_event("h3"));
            f.finish_keymap(app, &repair, 4, "h3");
            app.update(|cx| assert_eq!(f.workspace.read(cx).server_keymap.as_ref().unwrap().hash, "h3"));
            f.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn an_old_map_after_a_failed_repair_is_reread_only_once() {
    with_test_clipboard_workspace(
        module_path!(),
        "an_old_map_after_a_failed_repair_is_reread_only_once",
        |handle, app| {
            let mut f = Fixture::open_with_revision(handle, app, Some(69));
            let repair = f.start_keymap_repair(app);
            f.deliver_event(app, 3, keymap_event("h2"));
            f.reply_error(&repair, 3, "test_error");
            f.deliver_message(app);
            let retry = f.next_request();
            f.finish_keymap(app, &retry, 3, "h1");
            let ordinary = f.next_request();
            assert_eq!(ordinary["method"], "client.keymap");
            f.finish_keymap(app, &ordinary, 4, "h1");
            f.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_failed_keymap_repair_does_not_block_the_next_refresh() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_failed_keymap_repair_does_not_block_the_next_refresh",
        |handle, app| {
            let mut f = Fixture::open(handle, app);
            app.update(|cx| f.workspace.update(cx, |ws, _| ws.fetch_keymap()));
            let first = f.next_request();
            assert_eq!(first["method"], "client.keymap");
            f.finish_keymap(app, &first, 1, "h1");

            f.deliver_event(
                app,
                2,
                json!({"type":"event_dropped","payload":{"event_type":"keymap_changed","size":70000}}),
            );
            let repair = f.next_request();
            assert_eq!(repair["method"], "client.keymap");
            f.reply_error(&repair, 2, "fixture_refusal");
            f.deliver_message(app);

            f.deliver_event(app, 3, keymap_event("h2"));
            let next = f.next_request();
            assert_eq!(next["method"], "client.keymap");
            f.finish_keymap(app, &next, 3, "h2");
            app.update(|cx| {
                f.workspace.update(cx, |ws, _| {
                    assert_eq!(ws.server_keymap.as_ref().unwrap().hash, "h2");
                    assert_eq!(ws.keymap_request, 3);
                });
            });
        },
    );
}

#[::core::prelude::v1::test]
fn a_failed_transfer_probe_can_be_asked_again() {
    with_test_clipboard_workspace(module_path!(), "a_failed_transfer_probe_can_be_asked_again", |handle, app| {
        let mut f = Fixture::open(handle, app);
        app.update(|app_cx| f.workspace.update(app_cx, |ws, cx| ws.probe_transfer_support(cx)));
        let probe = f.next_request();
        assert_eq!(probe["method"], "block_creator.list");
        f.reply_error(&probe, 1, "fixture_refusal");
        f.deliver_message(app);

        app.update(|app_cx| f.workspace.update(app_cx, |ws, cx| ws.probe_transfer_support(cx)));
        let retry = f.next_request();
        assert_eq!(retry["method"], "block_creator.list");
    });
}
