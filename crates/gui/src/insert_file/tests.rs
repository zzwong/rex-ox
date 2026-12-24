use std::time::Duration;

use futures::{SinkExt, StreamExt, channel::oneshot};
use gpui_kit::TestApp;
use serde_json::{Value, json};
use tokio::{net::TcpListener, runtime::Runtime, sync::mpsc};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::workspace::tests::{
    TestPeer, accept_test_peer, accept_test_peer_with_revision, accept_test_terminal_generation, connect_test_peer,
    drag_resize::input, install_test_terminal_control, reinstall_test_control_at_accepted_epoch, show_test_session,
    show_test_snapshot, test_workspace_root_at, with_test_clipboard_workspace,
};

const UPLOAD: &str = "com.superlogical.terminal.upload_begin";
type Reply = oneshot::Sender<anyhow::Result<Option<Vec<PathBuf>>>>;

pub(in crate::workspace) struct Fixture {
    pub(in crate::workspace) window: WindowHandle<Workspace>,
    pub(in crate::workspace) rt: Runtime,
    pub(in crate::workspace) listener: TcpListener,
    pub(in crate::workspace) peer: TestPeer,
    events: mpsc::UnboundedReceiver<control::Event>,
    pub(in crate::workspace) file: PathBuf,
}

impl Fixture {
    fn enable_restart(&self, app: &mut TestApp) {
        use crate::settings::{HostIcon, RemoteHost};
        app.update(|cx| {
            crate::updates::restart::Restart::default().install(true, cx);
            self.window
                .update(cx, |ws, _, _| {
                    let address = ws.endpoint().to_owned();
                    ws.settings.remote_hosts.push(RemoteHost {
                        id: "alpha".into(),
                        name: "Lab Alpha".into(),
                        address: address.clone(),
                        icon: HostIcon::Server,
                        paused: false,
                        home_key: None,
                        allow_script_questions: false,
                        script_questions_identity: Some("one".into()),
                    });
                    let host = ws.settings.remote_control_source(&ws.local_server, &address).unwrap();
                    ws.remote_control.pin_host(Some(host));
                })
                .unwrap();
        });
    }

    fn wait_for_restart(&self, app: &mut TestApp) {
        for _ in 0..100 {
            app.run_until_parked();
            if app.update(crate::updates::restart::blocked).is_none() {
                return;
            }
            self.rt.block_on(async { tokio::time::sleep(Duration::from_millis(10)).await });
        }
        panic!("restart stayed blocked after the peer replied");
    }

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

    pub(in crate::workspace) fn assert_quiet(&mut self) {
        self.rt.block_on(assert_quiet(&mut self.peer, &self.listener));
    }

    fn release_with_paths(&self, app: &mut TestApp, paths: &[PathBuf]) {
        app.update(|cx| {
            cx.update_window(self.window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            let ws = self.window.read(cx).unwrap();
            let start = ws.painted_bounds("b1").unwrap().center();
            let release = ws.painted_bounds("b2").unwrap().center();
            input(
                self.window,
                cx,
                [
                    PlatformInput::FileDrop(FileDropEvent::Entered {
                        position: start,
                        paths: ExternalPaths(paths.iter().cloned().collect()),
                    }),
                    PlatformInput::FileDrop(FileDropEvent::Released { id: FileDropId::allocate(), position: release }),
                ],
            );
        });
        app.run_until_parked();
    }

    fn submit_at(&self, app: &mut TestApp, block: &str) {
        app.update(|cx| {
            let position = self.window.read(cx).unwrap().painted_bounds(block).unwrap().center();
            input(self.window, cx, [PlatformInput::FileDrop(FileDropEvent::Submit { position })]);
        });
        app.run_until_parked();
    }

    pub(in crate::workspace) fn drop_paths(&self, app: &mut TestApp, paths: &[PathBuf]) {
        self.release_with_paths(app, paths);
        self.submit_at(app, "b2");
    }

    fn assert_drop_rejected(&mut self, app: &mut TestApp) {
        app.update(|cx| {
            let ws = self.window.read(cx).unwrap();
            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), DROP_STOPPED);
            assert!(ws.palette.is_none());
        });
        self.assert_quiet();
    }

    #[track_caller]
    pub(in crate::workspace) fn wait(&self, app: &mut TestApp, check: impl Fn(&Workspace) -> bool) {
        for _ in 0..100 {
            app.run_until_parked();
            if app.update(|cx| check(self.window.read(cx).unwrap())) {
                return;
            }
            self.rt.block_on(async { tokio::time::sleep(Duration::from_millis(20)).await });
        }
        panic!("file selection did not reach the expected state");
    }

    pub(in crate::workspace) fn reply(&mut self, request: &Value, result: Value) {
        let mut response = json!({"type": "response", "id": request["id"]});
        response.as_object_mut().unwrap().extend(result.as_object().unwrap().clone());
        self.rt.block_on(self.peer.send(Message::text(response.to_string()))).unwrap();
    }

    pub(in crate::workspace) fn request(&mut self, app: &mut TestApp) -> Value {
        (0..100)
            .find_map(|_| {
                app.run_until_parked();
                self.rt.block_on(async {
                    let msg = tokio::time::timeout(Duration::from_millis(20), self.peer.next()).await.ok()??.unwrap();
                    Some(serde_json::from_str(&msg.into_text().unwrap()).unwrap())
                })
            })
            .expect("no request after selecting files")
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
    with_fixture_using(name, |ctl| ctl, test);
}

fn with_fixture_using(
    name: &str,
    prepare: impl FnOnce(control::Control) -> control::Control,
    test: impl FnOnce(&mut Fixture, &mut TestApp),
) {
    with_fixture_at(module_path!(), name, control::API_REVISION, prepare, test);
}

pub(in crate::workspace) fn with_fixture_at(
    module: &str,
    name: &str,
    revision: u64,
    prepare: impl FnOnce(control::Control) -> control::Control,
    test: impl FnOnce(&mut Fixture, &mut TestApp),
) {
    with_test_clipboard_workspace(module, name, |window, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
        let (listener, ctl, events, peer) = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let (control, peer) = tokio::join!(
                control::Control::connect(&endpoint),
                accept_test_peer_with_revision(&listener, false, revision)
            );
            let (ctl, events) = control.unwrap();
            (listener, ctl, events, peer)
        });
        let ctl = prepare(ctl);
        // The peer must stay available to detect an upload even after its root is replaced.
        let _keep_control_live = ctl.clone();
        app.update(|cx| {
            window
                .update(cx, |_, window, cx| {
                    window.replace_root(cx, |window, cx| {
                        test_workspace_root_at(
                            rt.handle(),
                            &format!("http://{}", listener.local_addr().unwrap()),
                            window,
                            cx,
                        )
                    });
                })
                .unwrap();
            window
                .update(cx, |ws, _, _| {
                    ws.local_server = "unix:///fixture-local.sock".into();
                    ws.settings.smooth_terminal_resizing = false;
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                    install_test_terminal_control(ws, ctl, rt.handle().clone(), |error| panic!("{error}"));
                    let mut snapshot = ws.snapshot().raw().clone();
                    let blocks = snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap();
                    blocks[0]["owner"] = json!("fixture");
                    let mut b2 = blocks[0].clone();
                    b2["block_id"] = json!("b2");
                    blocks.push(b2);
                    let layer = &mut snapshot["windows"][0]["layers"][0];
                    layer["layer_id"] = json!("base");
                    layer["kind"] = json!("tiled");
                    layer["layout"] = json!({"split":{
                        "direction":"horizontal", "ratio":0.5,
                        "before":{"block_id":"b1"}, "after":{"block_id":"b2"},
                    }});
                    show_test_snapshot(ws, snapshot);
                    for block in ["b1", "b2"] {
                        ws.terminals.install_test_follower(block);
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
fn restart_waits_for_insert_and_drop_uploads_started_after_the_preview() {
    use crate::updates::restart::{self, Blocked, Protocol};
    with_fixture("restart_waits_for_insert_and_drop_uploads_started_after_the_preview", |fixture, app| {
        fixture.enable_restart(app);
        assert_eq!(app.update(restart::blocked), None);
        let chosen = fixture.open(app);
        assert_eq!(app.update(restart::blocked), Some(Blocked::Dialog));
        fixture.select(chosen, app);
        let insert = fixture.request(app);
        assert_eq!(insert["method"], UPLOAD);
        assert_eq!(app.update(restart::blocked), Some(Blocked::Transfers));
        // The capability reply can arrive after an upload has replaced the chooser.
        let mut tarball = crate::updates::fixture_tarball(false, false).tarball().unwrap().clone();
        let data = tempfile::tempdir().unwrap();
        tarball.data = data.path().to_owned();
        let presence = crate::updates::presence::Presence::enter(&tarball.data, None).unwrap();
        let reservation = presence.reserve(&tarball.data).unwrap();
        assert_eq!(
            app.update(|cx| restart::start(&tarball, Protocol::Workspaces, reservation, Default::default(), cx)),
            Err(Blocked::Transfers.reason())
        );
        assert_eq!(presence.blocker(), None);
        fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
        let dropped = fixture.request(app);
        assert_eq!(dropped["method"], UPLOAD);
        fixture.reply(&insert, json!({"error":{"code":"refused","message":"fixture"}}));
        fixture.wait(app, |ws| ws.toast.as_ref().is_some_and(|toast| toast.text.contains("Insert File")));
        assert_eq!(app.update(restart::blocked), Some(Blocked::Transfers));
        fixture.reply(&dropped, json!({"error":{"code":"refused","message":"fixture"}}));
        fixture.wait_for_restart(app);
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn restart_waits_for_drop_transfer_preparation() {
    use crate::updates::restart::{Blocked, blocked};
    with_fixture("restart_waits_for_drop_transfer_preparation", |fixture, app| {
        fixture.enable_restart(app);
        let folder = fixture.file.with_file_name("Lab Alpha");
        std::fs::create_dir(&folder).unwrap();
        fixture.drop_paths(app, &[folder]);
        let request = fixture.request(app);
        assert_eq!(request["method"], "block_creator.list");
        assert_eq!(app.update(blocked), Some(Blocked::Transfers));
        fixture.reply(&request, json!({"payload":{"creators":[]}}));
        fixture.wait_for_restart(app);
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_file_drop_reserves_one_ordered_batch_for_the_unfocused_pane() {
    with_fixture("a_file_drop_reserves_one_ordered_batch_for_the_unfocused_pane", |fixture, app| {
        for local in [false, true] {
            app.update(|cx| {
                fixture
                    .window
                    .update(cx, |ws, _, _| {
                        if local {
                            ws.local_server = ws.endpoint().to_owned();
                        }
                        assert_eq!(rex_core::server::same_server(ws.endpoint(), &ws.local_server), local);
                        assert_eq!(ws.chosen_pane(), Some("b1"));
                    })
                    .unwrap();
            });
            let second = fixture.file.with_file_name("a second file.txt");
            std::fs::write(&second, b"second fixture").unwrap();
            fixture.drop_paths(app, &[fixture.file.clone(), second]);
            let mut batch = None;
            for (index, name) in ["selection.txt", "a second file.txt"].into_iter().enumerate() {
                let request = fixture.request(app);
                assert_eq!(request["method"], UPLOAD, "drop must start Insert File, not file copying");
                assert_eq!(request["payload"]["session_id"], "fixture");
                assert_eq!(request["payload"]["block_id"], "b2");
                let args = &request["payload"]["args"];
                assert_eq!(args["name"], name);
                assert_eq!(args["index"], index);
                assert_eq!(args["count"], 2);
                let id = args["batch"].as_str().expect("batch ID");
                assert_eq!(batch.get_or_insert_with(|| id.to_owned()), id);
                let result = if index == 0 {
                    json!({"payload": {"ticket": "BwcHBwcHBwcHBwcHBwcHBw"}})
                } else {
                    json!({"error": {"code": "refused", "message": "fixture"}})
                };
                fixture.reply(&request, result);
            }
            fixture.assert_quiet();
            app.update(|cx| assert!(fixture.window.read(cx).unwrap().palette.is_none()));
        }
    });
}

#[::core::prelude::v1::test]
fn a_connection_that_is_not_a_local_socket_gets_copies_whatever_the_row_says() {
    with_fixture("a_connection_that_is_not_a_local_socket_gets_copies_whatever_the_row_says", |fixture, app| {
        app.update(|cx| {
            fixture
                .window
                .update(cx, |ws, _, _| {
                    ws.local_server = ws.endpoint().to_owned();
                    let mut view = next_view(ws);
                    let row = &mut view["windows"][0]["layers"][0]["blocks"][1];
                    row["creator_name"] = json!("com.superlogical.terminal");
                    row["host_id"] = json!("h1");
                    ws.on_view(view);
                })
                .unwrap();
        });
        fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
        let request = fixture.request(app);
        assert_eq!(request["method"], UPLOAD);
        assert!(!request.to_string().contains(fixture.file.parent().unwrap().to_str().unwrap()));
        fixture.reply(&request, json!({"error": {"code": "refused", "message": "fixture"}}));
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_file_list_without_a_native_release_cannot_target_the_current_pane() {
    with_fixture("a_file_list_without_a_native_release_cannot_target_the_current_pane", |fixture, app| {
        app.update(|cx| {
            cx.update_window(fixture.window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            let position = fixture.window.read(cx).unwrap().painted_bounds("b2").unwrap().center();
            // The legacy events alone can't authorize a file drop.
            input(
                fixture.window,
                cx,
                [
                    PlatformInput::FileDrop(FileDropEvent::Entered {
                        position,
                        paths: ExternalPaths([fixture.file.clone()].into_iter().collect()),
                    }),
                    PlatformInput::FileDrop(FileDropEvent::Submit { position }),
                ],
            );
        });
        app.run_until_parked();
        fixture.assert_quiet();
    });
}

fn release_before_paths(fixture: &Fixture, app: &mut TestApp) -> FileDropId {
    let id = FileDropId::allocate();
    app.update(|cx| {
        cx.update_window(fixture.window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        let position = fixture.window.read(cx).unwrap().painted_bounds("b2").unwrap().center();
        input(fixture.window, cx, [PlatformInput::FileDrop(FileDropEvent::Released { id, position })]);
    });
    id
}

fn deliver_late_paths(fixture: &Fixture, app: &mut TestApp) {
    app.update(|cx| {
        let position = fixture.window.read(cx).unwrap().painted_bounds("b2").unwrap().center();
        input(
            fixture.window,
            cx,
            [
                PlatformInput::FileDrop(FileDropEvent::Entered {
                    position,
                    paths: ExternalPaths([fixture.file.clone()].into_iter().collect()),
                }),
                PlatformInput::FileDrop(FileDropEvent::Submit { position }),
            ],
        );
    });
    app.run_until_parked();
}

#[::core::prelude::v1::test]
fn a_late_file_list_inserts_once_into_the_released_pane() {
    with_fixture("a_late_file_list_inserts_once_into_the_released_pane", |fixture, app| {
        release_before_paths(fixture, app);
        fixture.assert_quiet();
        deliver_late_paths(fixture, app);
        let request = fixture.request(app);
        assert_eq!(request["method"], UPLOAD);
        assert_eq!(request["payload"]["block_id"], "b2");
        assert_eq!(request["payload"]["args"]["name"], "selection.txt");
        fixture.reply(&request, json!({"error": {"code": "refused", "message": "fixture"}}));
        deliver_late_paths(fixture, app);
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn an_exit_or_cancel_discards_only_the_finished_release() {
    with_fixture("an_exit_or_cancel_discards_only_the_finished_release", |fixture, app| {
        for cancelled in [false, true] {
            let id = release_before_paths(fixture, app);
            app.update(|cx| {
                input(
                    fixture.window,
                    cx,
                    [PlatformInput::FileDrop(if cancelled {
                        FileDropEvent::ReleaseFinished { id }
                    } else {
                        FileDropEvent::Exited
                    })],
                );
                assert!(fixture.window.read(cx).unwrap().released_drop.is_none());
            });
            deliver_late_paths(fixture, app);
            fixture.assert_quiet();
        }
        let obsolete = release_before_paths(fixture, app);
        let current = release_before_paths(fixture, app);
        app.update(|cx| {
            input(fixture.window, cx, [PlatformInput::FileDrop(FileDropEvent::ReleaseFinished { id: obsolete })]);
            assert!(fixture.window.read(cx).unwrap().released_drop.as_ref().is_some_and(|drop| drop.id == current));
        });
        deliver_late_paths(fixture, app);
        let request = fixture.request(app);
        assert_eq!(request["method"], UPLOAD);
        fixture.reply(&request, json!({"error": {"code": "refused", "message": "fixture"}}));
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_drop_cannot_use_a_new_connection_after_release() {
    with_fixture("a_drop_cannot_use_a_new_connection_after_release", |fixture, app| {
        release_before_paths(fixture, app);
        app.update(|cx| {
            fixture.window.update(cx, |ws, _, _| reinstall_test_control_at_accepted_epoch(ws)).unwrap();
        });
        deliver_late_paths(fixture, app);
        fixture.assert_drop_rejected(app);
    });
}

#[::core::prelude::v1::test]
fn a_drop_does_not_replace_a_pending_chooser() {
    with_fixture("a_drop_does_not_replace_a_pending_chooser", |fixture, app| {
        let reply = fixture.open(app);
        let missing = fixture.file.with_file_name("missing.txt");
        fixture.drop_paths(app, &[missing]);
        fixture.wait(app, |ws| ws.toast.as_ref().is_some_and(|toast| toast.text == UNREADABLE));
        fixture.assert_quiet();

        fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
        let drop = fixture.request(app);
        assert_eq!(drop["method"], UPLOAD);
        assert_eq!(drop["payload"]["block_id"], "b2");
        fixture.reply(&drop, json!({"error": {"code": "refused", "message": "fixture"}}));
        fixture.select(reply, app);
        let chooser = fixture.request(app);
        assert_eq!(chooser["method"], UPLOAD);
        assert_eq!(chooser["payload"]["block_id"], "b1");
        fixture.reply(&chooser, json!({"error": {"code": "refused", "message": "fixture"}}));
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_drop_on_the_tiled_divider_is_ignored() {
    with_fixture("a_drop_on_the_tiled_divider_is_ignored", |fixture, app| {
        app.update(|cx| {
            cx.update_window(fixture.window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            let ws = fixture.window.read(cx).unwrap();
            let release = ws.surface.placement.dividers[0].bounds.center();
            input(
                fixture.window,
                cx,
                [
                    PlatformInput::FileDrop(FileDropEvent::Entered {
                        position: release,
                        paths: ExternalPaths([fixture.file.clone()].into_iter().collect()),
                    }),
                    PlatformInput::FileDrop(FileDropEvent::Released { id: FileDropId::allocate(), position: release }),
                    PlatformInput::FileDrop(FileDropEvent::Submit { position: release }),
                ],
            );
        });
        app.run_until_parked();
        fixture.assert_quiet();
        app.update(|cx| {
            let ws = fixture.window.read(cx).unwrap();
            assert!(ws.file_choice.is_none() && ws.toast.is_none() && ws.palette.is_none());
        });
    });
}

#[::core::prelude::v1::test]
fn a_drop_with_a_folder_keeps_the_whole_selection_for_confirmation() {
    use crate::{palette::Mode, workspace::file_transfer::Page};

    with_fixture("a_drop_with_a_folder_keeps_the_whole_selection_for_confirmation", |fixture, app| {
        let folder = fixture.file.with_file_name("selection folder");
        std::fs::create_dir(&folder).unwrap();
        let paths = [fixture.file.clone(), folder];
        fixture.drop_paths(app, &paths);
        let request = fixture.request(app);
        assert_eq!(request["method"], "block_creator.list");
        fixture
            .reply(&request, json!({"payload": {"creators":[{"flavors":[{"flavor":rex_core::fs_transfer::FLAVOR}]}]}}));
        let request = fixture.request(app);
        assert_eq!(request["method"], "com.superlogical.terminal.process");
        assert_eq!(request["payload"]["block_id"], "b2");
        fixture.reply(&request, json!({"payload": {"child":{"cwd":"/fixture/work"}}}));
        fixture.wait(app, |ws| {
            let Some(Mode::Transfer(page @ Page::Confirm(_))) = ws.palette.as_ref().map(|p| &p.mode) else {
                return false;
            };
            let (lines, _) = page.detail().unwrap();
            assert!(lines[0].contains("selection.txt") && lines[0].contains("selection folder"));
            assert_eq!(page.rows().0[1].title, "Upload");
            true
        });
        let request = fixture.request(app);
        assert_eq!(request["method"], "session.list", "the palette can refresh the session list but not send files");
        fixture.reply(&request, json!({"payload": {"sessions":[]}}));
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_drop_of_seventeen_files_sends_nothing() {
    with_fixture("a_drop_of_seventeen_files_sends_nothing", |fixture, app| {
        let paths: Vec<_> =
            (0..=upload::MAX_BATCH_FILES).map(|i| fixture.file.with_file_name(format!("item{i}.txt"))).collect();
        for path in &paths {
            std::fs::write(path, b"fixture").unwrap();
        }
        fixture.drop_paths(app, &paths);
        fixture.wait(app, |ws| ws.toast.as_ref().is_some_and(|toast| toast.text == "Drop up to 16 files at a time."));
        fixture.assert_quiet();
    });
}

fn drop_while_changing(name: &str, change: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>)) {
    drop_while_changing_then(name, change, |_, _| {});
}

fn drop_while_changing_then(
    name: &str,
    change: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
    after: impl FnOnce(&mut Fixture, &mut TestApp),
) {
    with_fixture(name, |fixture, app| {
        // Hold the file inspection until the workspace changes.
        let (unblock, blocked) = std::sync::mpsc::channel();
        let _guard = fixture.rt.spawn_blocking(move || blocked.recv());
        fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
        app.update(|cx| {
            fixture
                .window
                .update(cx, |ws, window, cx| {
                    assert!(ws.inspecting_drops.iter().any(|target| target.strong_count() > 0));
                    assert!(ws.file_choice.is_none());
                    change(ws, window, cx);
                })
                .unwrap();
        });
        after(fixture, app);
        unblock.send(()).unwrap();
        fixture.wait(app, |ws| ws.toast.as_ref().is_some_and(|toast| toast.text == DROP_STOPPED));
        fixture.assert_drop_rejected(app);
    });
}

pub(in crate::workspace) fn next_view(ws: &Workspace) -> Value {
    let mut view = ws.snapshot().raw().clone();
    view["revision"] = json!(ws.view_floor() + 1);
    view
}

fn remove_drop_pane(view: &mut Value) -> Value {
    let layer = &mut view["windows"][0]["layers"][0];
    layer["layout"] = json!({"block_id":"b1"});
    layer["blocks"].as_array_mut().unwrap().pop().unwrap()
}

#[::core::prelude::v1::test]
fn a_drop_stops_when_its_pane_closes() {
    drop_while_changing("a_drop_stops_when_its_pane_closes", |ws, _, _| {
        let mut view = next_view(ws);
        remove_drop_pane(&mut view);
        ws.on_view(view);
    });
}

#[::core::prelude::v1::test]
fn a_drop_stops_when_its_pane_moves_to_another_tab() {
    drop_while_changing("a_drop_stops_when_its_pane_moves_to_another_tab", |ws, _, _| {
        let mut view = next_view(ws);
        let b2 = remove_drop_pane(&mut view);
        view["windows"].as_array_mut().unwrap().push(json!({
            "window_id":"other", "focused_block_id":"b2", "layers":[{
                "layer_id":"other-base", "kind":"tiled", "blocks":[b2], "layout":{"block_id":"b2"},
            }],
        }));
        ws.on_view(view);
    });
}

#[::core::prelude::v1::test]
fn a_drop_stops_when_its_pane_becomes_unavailable_even_if_it_comes_back() {
    let name = "a_drop_stops_when_its_pane_becomes_unavailable_even_if_it_comes_back";
    let leave_and_return = |ws: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
        ws.settle_pane_availability();
        let gone = json!({"state": "unavailable", "reason": "plugin_crashed", "message": "fixture"});
        for payload in [json!({"block_id": "b2", "availability": gone}), json!({"block_id": "b2"})] {
            ws.on_block_availability(ws.accepted_epoch(), &payload, cx);
            assert_eq!(ws.pane_availability("b2").is_some(), payload["availability"].is_object());
        }
    };
    drop_while_changing_then(name, leave_and_return, |fixture, app| {
        assert_eq!(fixture.request(app)["method"], "session.view", "a pane that comes back refreshes the view");
    });
}

#[::core::prelude::v1::test]
fn a_drop_cannot_follow_a_tab_switch() {
    drop_while_changing("a_drop_cannot_follow_a_tab_switch", |ws, _, _| {
        let mut view = next_view(ws);
        view["windows"].as_array_mut().unwrap().push(json!({"window_id":"other", "layers":[]}));
        view["active_window_id"] = json!("other");
        ws.on_view(view);
    });
}

#[::core::prelude::v1::test]
fn a_drop_cannot_follow_a_session_switch() {
    drop_while_changing("a_drop_cannot_follow_a_session_switch", |ws, _, _| show_test_session(ws, "other"));
}

#[::core::prelude::v1::test]
fn a_drop_cannot_follow_a_host_switch() {
    drop_while_changing("a_drop_cannot_follow_a_host_switch", |ws, window, cx| {
        window.replace_root(cx, |window, cx| test_workspace_root_at(&ws.rt, "unix:///fixture-other.sock", window, cx));
    });
}

#[::core::prelude::v1::test]
fn a_drop_cannot_follow_a_new_control_installation() {
    drop_while_changing("a_drop_cannot_follow_a_new_control_installation", |ws, _, _| {
        reinstall_test_control_at_accepted_epoch(ws);
    });
}

#[::core::prelude::v1::test]
fn an_unanswered_drop_warns_without_sending_it_again() {
    with_fixture_using(
        "an_unanswered_drop_warns_without_sending_it_again",
        control::Control::with_short_reply_deadline,
        |fixture, app| {
            fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
            assert_eq!(fixture.request(app)["method"], UPLOAD);
            fixture.wait(app, |ws| ws.toast.as_ref().is_some_and(|toast| toast.text == UNCONFIRMED));
            fixture.assert_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_server_without_insert_file_does_not_receive_file_bytes() {
    with_fixture("a_server_without_insert_file_does_not_receive_file_bytes", |fixture, app| {
        fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
        let request = fixture.request(app);
        assert_eq!(request["method"], UPLOAD);
        fixture.reply(&request, json!({"error": {"code": "unknown_method", "message": "fixture"}}));
        fixture.wait(app, |ws| ws.toast.as_ref().is_some_and(|toast| toast.text == UNSUPPORTED));
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn palette_insert_file_keeps_chooser_and_inspection_notices() {
    with_fixture("palette_insert_file_keeps_chooser_and_inspection_notices", |fixture, app| {
        let reply = fixture.open(app);
        reply.send(Err(anyhow::anyhow!("fixture chooser failure"))).unwrap();
        fixture.wait(app, |ws| {
            ws.toast
                .as_ref()
                .is_some_and(|toast| toast.text == "Couldn't open the file chooser: fixture chooser failure")
        });

        let reply = fixture.open(app);
        reply.send(Ok(Some(vec![fixture.file.clone(); upload::MAX_BATCH_FILES + 1]))).unwrap();
        fixture.wait(app, |ws| {
            ws.toast.as_ref().is_some_and(|toast| toast.text == "Insert File: Select at most 16 files at a time")
        });

        let reply = fixture.open(app);
        let missing = fixture.file.with_file_name("missing.txt");
        reply.send(Ok(Some(vec![missing.clone()]))).unwrap();
        let cause = std::fs::metadata(&missing).unwrap_err();
        let expected = format!("Insert File: {} can't be read: {cause}", missing.display());
        fixture.wait(app, |ws| ws.toast.as_ref().is_some_and(|toast| toast.text.as_ref() == expected));
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn palette_insert_file_keeps_upload_failure_notices() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let elapsed =
        rt.block_on(async { tokio::time::timeout(Duration::ZERO, std::future::pending::<()>()).await.unwrap_err() });
    assert_eq!(failure_message(&elapsed.into(), true, Source::Chooser), "Insert File timed out sending the files.");
    let error = anyhow::anyhow!("fixture stream failure");
    assert_eq!(
        failure_message(&error, true, Source::Chooser),
        "Insert File couldn't finish sending the files: the upload stream failed."
    );
    with_fixture("palette_insert_file_keeps_upload_failure_notices", |fixture, app| {
        let reply = fixture.open(app);
        fixture.select(reply, app);
        let request = fixture.request(app);
        fixture.reply(&request, json!({"error": {"code": "unknown_method", "message": "fixture"}}));
        fixture.wait(app, |ws| {
            ws.toast.as_ref().is_some_and(|toast| toast.text == "Rex refused Insert File. No paths were inserted.")
        });
        fixture.assert_quiet();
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
                            None,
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
        let request = fixture.request(app);
        assert_eq!(request["method"], UPLOAD);
        assert_eq!(request["payload"]["block_id"], "b1");
        assert_eq!(request["payload"]["args"]["name"], "selection.txt");
        fixture.assert_quiet();
    });
}
