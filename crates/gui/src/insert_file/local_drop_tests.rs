//! Drops while the test process is both ends of the Unix socket, so the same-machine proof can hold.

use std::{
    os::unix::process::{CommandExt, parent_id},
    process::Command,
    time::Duration,
};

use futures::{SinkExt, StreamExt};
use ghostty_vt::{Terminal, terminal::Options};
use gpui_kit::TestApp;
use rex_core::pane::Pane;
use serde_json::{Value, json};
use tokio::{
    net::{UnixListener, UnixStream},
    runtime::Runtime,
    sync::mpsc,
};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};

use super::*;
use crate::{
    theme::alpha,
    workspace::{
        Attachments, Msg, ordered_queue,
        same_machine::TestProc,
        tests::{
            accept_test_stream, accept_test_terminal_generation, drag_resize::input, install_test_mirror,
            install_test_terminal_control, pin_test_quick_tab, reinstall_test_control_at_accepted_epoch,
            script_question_keys::dispatch_key, show_test_session, show_test_snapshot, test_workspace_root_at,
            with_test_clipboard_workspace,
        },
        tiled_drag::DROP_BLUE,
    },
};

const UPLOAD: &str = "com.superlogical.terminal.upload_begin";

struct Lab<'a> {
    window: WindowHandle<Workspace>,
    app: &'a mut TestApp,
    rt: Runtime,
    listener: UnixListener,
    peer: WebSocketStream<UnixStream>,
    events: mpsc::UnboundedReceiver<control::Event>,
    msgs: mpsc::UnboundedReceiver<Msg>,
    folder: PathBuf,
    _socket: tempfile::TempDir,
}

fn block(id: &str) -> Value {
    json!({"block_id": id, "flavor": "com.superlogical.terminal.shell", "creator_name": "com.superlogical.terminal",
        "ui": ["terminal"], "host_id": "h1", "owner": "fixture"})
}

fn attach_screen(ws: &mut Workspace, block: &str) {
    let terminal = Terminal::new(Options { cols: 40, rows: 12, max_scrollback: 0 }).unwrap();
    install_test_mirror(ws, block, Pane::for_terminal(terminal).unwrap());
    ws.terminals.install_test_follower(block);
}

fn with_lab(name: &str, test: impl FnOnce(&mut Lab<'_>)) {
    with_lab_behind(name, |_| {}, test);
}

fn with_lab_behind(name: &str, listener: impl FnOnce(&UnixListener), test: impl FnOnce(&mut Lab<'_>)) {
    with_test_clipboard_workspace(module_path!(), name, |window, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let socket = crate::test_socket::socket_dir(&["rex.sock"]);
        let endpoint = format!("unix://{}", socket.path().join("rex.sock").display());
        let (listener, ctl, events, peer) = rt.block_on(async {
            let bound = UnixListener::bind(socket.path().join("rex.sock")).unwrap();
            listener(&bound);
            let (ctl, peer) = tokio::join!(control::Control::connect(&endpoint), async {
                accept_test_stream(bound.accept().await.unwrap().0, false).await
            });
            let (ctl, events) = ctl.unwrap();
            (bound, ctl, events, peer)
        });
        let _keep_control_live = ctl.clone();
        let (tx, msgs) = mpsc::unbounded_channel();
        app.update(|cx| {
            window
                .update(cx, |_, window, cx| {
                    window.replace_root(cx, |window, cx| test_workspace_root_at(rt.handle(), &endpoint, window, cx));
                })
                .unwrap();
            window
                .update(cx, |ws, window, cx| {
                    ws.local_server = endpoint.clone();
                    ws.settings.animation_style = crate::settings::AnimationStyle::Off;
                    ws.settings.smooth_terminal_resizing = false;
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                    install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |error| panic!("{error}"));
                    ws.msg_tx = tx;
                    show_test_snapshot(
                        ws,
                        json!({"session_id": "fixture", "revision": 1, "active_window_id": "w1", "windows": [
                            {"window_id": "w1", "focused_block_id": "b1", "layers": [
                                {"layer_id": "base", "kind": "tiled", "blocks": [block("b1"), block("b2")],
                                 "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                                    "before": {"block_id": "b1"}, "after": {"block_id": "b2"}}}},
                            ]},
                            {"window_id": "w2", "focused_block_id": "away", "layers": [
                                {"layer_id": "base2", "kind": "tiled", "blocks": [block("away")],
                                 "layout": {"block_id": "away"}},
                            ]},
                        ]}),
                    );
                    for block in ["b1", "b2", "float"] {
                        attach_screen(ws, block);
                    }
                    let (jobs, rx) = ordered_queue::channel();
                    ws.ordered_tx = Some(jobs);
                    let attachments = Attachments::new(ctl.clone(), ws.accepted_epoch(), "fixture".into());
                    let replies = ws.msg_tx.clone();
                    ws.rt.spawn(ordered_queue::run_ordered(rx, ctl, attachments, replies, ws.incarnation()));
                    ws.surface.focus.focus(window, cx);
                })
                .unwrap();
        });
        let folder = PathBuf::from(std::env::var_os("HOME").unwrap()).join("Lab files");
        std::fs::create_dir_all(folder.join("fixtures")).unwrap();
        for name in ["notes.md", "report.csv"] {
            std::fs::write(folder.join(name), b"fixture").unwrap();
        }
        let mut lab = Lab { window, app, rt, listener, peer, events, msgs, folder, _socket: socket };
        lab.settle();
        test(&mut lab);
    });
}

impl Lab<'_> {
    fn ws<R>(&mut self, f: impl FnOnce(&mut Workspace, &mut Context<Workspace>) -> R) -> R {
        self.app.update(|cx| self.window.update(cx, |ws, _, cx| f(ws, cx)).unwrap())
    }

    fn pump(&mut self) {
        self.app.run_until_parked();
        while let Ok(msg) = self.msgs.try_recv() {
            self.ws(|ws, cx| ws.on_msg(msg, cx));
        }
        self.app.run_until_parked();
    }

    /// Runs the server's side and the proof, but none of the window's turns.
    fn run_proof(&mut self) {
        self.rt.block_on(async { tokio::time::sleep(Duration::from_millis(60)).await });
    }

    fn settle(&mut self) {
        for _ in 0..5 {
            self.pump();
            self.rt.block_on(async { tokio::time::sleep(Duration::from_millis(10)).await });
        }
        self.pump();
        let window = self.window.into();
        self.app.update(|cx| cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx)).unwrap());
        for _ in 0..2 {
            self.app.update(|cx| _ = cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx)).unwrap());
        }
        self.pump();
    }

    fn next(&mut self) -> Option<Value> {
        for _ in 0..4 {
            self.pump();
            let wait = Duration::from_millis(25);
            let frame = self.rt.block_on(async { tokio::time::timeout(wait, self.peer.next()).await });
            let Ok(Some(Ok(frame))) = frame else { continue };
            let Ok(text) = frame.into_text() else { continue };
            let request: Value = serde_json::from_str(&text).unwrap();
            let resize = request["method"] == "block.method" && request["payload"]["method"] == "resize";
            let read = request["method"] == "session.view";
            if !resize && !read && request["method"] != "data.connect" {
                return Some(request);
            }
            let view = if read { self.ws(|ws, _| ws.snapshot().raw().clone()) } else { json!({}) };
            self.reply(&request, view);
        }
        None
    }

    #[track_caller]
    fn request(&mut self, method: &str) -> Value {
        let Some(request) = (0..20).find_map(|_| self.next()) else {
            panic!("no {method}, notice {:?}", self.notice())
        };
        assert_eq!(request["method"], method, "{request}");
        request
    }

    #[track_caller]
    fn quiet(&mut self) {
        assert_eq!(self.next(), None);
        let listener = &self.listener;
        let extra =
            self.rt.block_on(async { tokio::time::timeout(Duration::from_millis(20), listener.accept()).await });
        assert!(extra.is_err(), "a new connection");
    }

    fn answer(&mut self, request: &Value, result: Value) {
        let mut reply = json!({"type": "response", "id": request["id"], "seq": 0});
        reply.as_object_mut().unwrap().extend(result.as_object().unwrap().clone());
        self.rt.block_on(self.peer.send(Message::text(reply.to_string()))).unwrap();
    }

    fn reply(&mut self, request: &Value, payload: Value) {
        self.answer(request, json!({"payload": payload}));
    }

    fn refuse(&mut self, request: &Value) {
        self.answer(request, json!({"error": {"code": "refused", "message": "fixture"}}));
    }

    fn prove(&mut self, status: &Value) {
        self.reply(status, json!({"host_id": "h1", "pid": std::process::id()}));
    }

    #[track_caller]
    fn wrote(&mut self, block: &str, data: &str) {
        let request = self.request("block.method");
        let payload = &request["payload"];
        assert_eq!((&payload["method"], &payload["block_id"]), (&json!("write"), &json!(block)));
        assert_eq!(payload["args"]["data"], data);
        self.reply(&request, json!({}));
    }

    /// Expects a copy of `name`, and nothing that says where it is.
    #[track_caller]
    fn copied(&mut self, name: &str) {
        let request = self.request(UPLOAD);
        assert_eq!(request["payload"]["args"]["name"], name);
        assert!(!request.to_string().contains("Lab files"), "{request}");
        self.refuse(&request);
        self.settle();
        let notice = self.notice();
        assert_eq!(notice.as_deref(), Some("Rex refused Insert File. No paths were inserted."));
    }

    fn notice(&mut self) -> Option<String> {
        self.ws(|ws, _| ws.toast.take().map(|toast| toast.text.to_string()))
    }

    #[track_caller]
    fn stopped(&mut self) {
        self.settle();
        assert_eq!(self.notice().as_deref(), Some(DROP_STOPPED));
        self.quiet();
    }

    fn paths(&self, names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|name| self.folder.join(name)).collect()
    }

    /// The text a drop of these plain names types.
    fn typed(&self, names: &[&str]) -> String {
        let folder = self.folder.to_str().unwrap().replace(' ', "\\ ");
        names.iter().map(|name| format!("{folder}/{name} ")).collect()
    }

    fn center(&mut self, block: &str) -> Point<Pixels> {
        self.ws(|ws, _| ws.painted_bounds(block).unwrap().center())
    }

    fn files(&mut self, events: impl IntoIterator<Item = FileDropEvent>) {
        self.app.update(|cx| input(self.window, cx, events.into_iter().map(PlatformInput::FileDrop)));
    }

    fn enter(&mut self, position: Point<Pixels>, paths: &[PathBuf]) {
        self.files([FileDropEvent::Entered { position, paths: ExternalPaths(paths.iter().cloned().collect()) }]);
    }

    fn drop_at(&mut self, position: Point<Pixels>, paths: &[PathBuf]) {
        self.enter(position, paths);
        self.files([
            FileDropEvent::Released { id: FileDropId::allocate(), position },
            FileDropEvent::Submit { position },
        ]);
        self.pump();
    }

    fn drop_on(&mut self, block: &str, names: &[&str]) {
        let (at, paths) = (self.center(block), self.paths(names));
        self.drop_at(at, &paths);
    }

    /// Drops a file on `b2` and returns the question it asks Rex.
    #[track_caller]
    fn pending(&mut self) -> Value {
        self.drop_on("b2", &["notes.md"]);
        self.request("server.status")
    }

    fn view(&mut self, change: impl FnOnce(&mut Value)) {
        self.ws(|ws, _| {
            let mut view = ws.snapshot().raw().clone();
            view["revision"] = json!(ws.view_floor() + 1);
            change(&mut view);
            ws.on_view(view);
        });
    }

    fn row(&mut self, index: usize, key: &str, value: Value) {
        self.view(|view| view["windows"][0]["layers"][0]["blocks"][index][key] = value);
        self.settle();
    }

    fn key(&mut self, key: &'static str) {
        self.app.update(|cx| dispatch_key(self.window, cx, Keystroke::parse(key).unwrap()));
        self.pump();
    }

    #[track_caller]
    fn typed_key(&mut self, key: &str) {
        let request = self.request("client.key");
        assert_eq!(request["payload"]["key"]["key"], key, "{request}");
        self.reply(&request, json!({}));
    }

    /// The panes with a drop outline.
    fn outlined(&mut self) -> Vec<String> {
        self.settle();
        let ink = alpha(DROP_BLUE, if self.ws(|ws, _| ws.theme.dark) { 1.0 } else { 0.75 });
        self.app.update(|cx| {
            let look = |ws: &mut Workspace, window: &mut Window, _: &mut Context<Workspace>| {
                let scale = window.scale_factor();
                let outlines: Vec<_> = window
                    .painted_quads()
                    .into_iter()
                    .filter(|quad| quad.border_color == ink)
                    .map(|q| q.bounds)
                    .collect();
                let painted = ws.surface.painted.iter();
                painted
                    .filter(|(_, bounds)| {
                        // Paint rounds to whole device pixels.
                        let whole = bounds.scale(scale).map(|edge| edge.0.round() as i32);
                        outlines.iter().any(|outline| outline.map(|edge| edge.0.round() as i32) == whole)
                    })
                    .map(|(block, _)| block.clone())
                    .collect()
            };
            self.window.update(cx, look).unwrap()
        })
    }
}

#[::core::prelude::v1::test]
fn a_drop_on_this_computer_types_the_original_paths() {
    with_lab("a_drop_on_this_computer_types_the_original_paths", |lab| {
        let many: Vec<String> = (0..=upload::MAX_BATCH_FILES).map(|i| format!("item{i}.txt")).collect();
        for name in &many {
            std::fs::write(lab.folder.join(name), b"fixture").unwrap();
        }
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        for names in [&["notes.md"][..], &["notes.md", "report.csv"], &["fixtures"], &["notes.md", "fixtures"], &many] {
            lab.drop_on("b2", names);
            let status = lab.request("server.status");
            lab.prove(&status);
            let typed = lab.typed(names);
            lab.wrote("b2", &typed);
            lab.settle();
            lab.quiet();
            assert_eq!(lab.notice(), None);
            lab.ws(|ws, _| {
                assert_eq!(ws.chosen_pane(), Some("b1"), "a drop doesn't move the focus");
                assert!(ws.palette.is_none());
            });
        }
    });
}

#[::core::prelude::v1::test]
fn a_row_that_is_not_plainly_local_gets_copies_without_asking() {
    with_lab("a_row_that_is_not_plainly_local_gets_copies_without_asking", |lab| {
        let good = block("b2");
        for (key, value) in [
            ("host", json!("elsewhere")),
            ("host_id", Value::Null),
            ("host_id", json!(" ")),
            ("creator_name", json!("com.example.browser")),
            ("creator_name", Value::Null),
        ] {
            lab.row(1, key, value);
            lab.drop_on("b2", &["notes.md"]);
            lab.copied("notes.md");
            lab.row(1, key, good[key].clone());
        }
        lab.quiet();
    });
}

#[::core::prelude::v1::test]
fn an_answer_that_does_not_prove_this_machine_gets_copies() {
    with_lab("an_answer_that_does_not_prove_this_machine_gets_copies", |lab| {
        let (host, pid) = (json!("h1"), json!(std::process::id()));
        for status in [
            json!({"host_id": "h2", "pid": pid}),
            json!({"pid": pid}),
            // A live process on this machine that doesn't hold the socket, as when a relay does.
            json!({"host_id": host, "pid": parent_id()}),
            json!({"host_id": host, "pid": 0}),
            json!({"host_id": host}),
        ] {
            let request = lab.pending();
            lab.reply(&request, status);
            lab.copied("notes.md");
        }
        let request = lab.pending();
        lab.refuse(&request);
        lab.copied("notes.md");
        lab.quiet();
    });
}

#[::core::prelude::v1::test]
fn a_server_in_another_mount_namespace_gets_copies() {
    with_lab("a_server_in_another_mount_namespace_gets_copies", |lab| {
        let proc = lab.folder.with_file_name("proc");
        let namespace = |process: &str| {
            let dir = proc.join(process).join("ns");
            std::fs::create_dir_all(&dir).unwrap();
            dir.join("mnt")
        };
        let (own, server) = (namespace("self"), namespace(&std::process::id().to_string()));
        std::fs::write(&own, b"").unwrap();
        lab.app.update(|cx| cx.set_global(TestProc(proc.clone())));
        let request = lab.pending();
        lab.prove(&request);
        lab.copied("notes.md");

        std::fs::write(&server, b"").unwrap();
        let request = lab.pending();
        lab.prove(&request);
        lab.copied("notes.md");

        std::fs::remove_file(&server).unwrap();
        std::fs::hard_link(&own, &server).unwrap();
        let request = lab.pending();
        lab.prove(&request);
        let typed = lab.typed(&["notes.md"]);
        lab.wrote("b2", &typed);
    });
}

#[::core::prelude::v1::test]
fn a_server_started_by_its_socket_still_counts_as_this_machine() {
    let listen_elsewhere = |listener: &UnixListener| {
        let socket = rustix::io::dup(listener).unwrap();
        let mut child = Command::new("true");
        // SAFETY: the child only makes a system call before it runs the program.
        unsafe { child.pre_exec(move || rustix::net::listen(&socket, 8).map_err(Into::into)) };
        assert!(child.status().unwrap().success());
    };
    with_lab_behind("a_server_started_by_its_socket_still_counts_as_this_machine", listen_elsewhere, |lab| {
        let peer = lab.ws(|ws, _| ws.installed_control().unwrap().local_peer_pid(ws.accepted_epoch()));
        assert_ne!(peer, Some(std::process::id()), "the credentials must name the process that listened");
        let request = lab.pending();
        lab.prove(&request);
        let typed = lab.typed(&["notes.md"]);
        lab.wrote("b2", &typed);
    });
}

fn reconnect(lab: &mut Lab<'_>) {
    lab.peer = lab.rt.block_on(async {
        lab.peer.send(Message::Close(None)).await.unwrap();
        let peer = accept_test_stream(lab.listener.accept().await.unwrap().0, true).await;
        assert!(matches!(lab.events.recv().await, Some(control::Event::Lost(_))));
        assert!(matches!(lab.events.recv().await, Some(control::Event::Back { .. })));
        peer
    });
    lab.ws(|ws, _| accept_test_terminal_generation(ws, true));
}

#[::core::prelude::v1::test]
fn a_reconnect_after_the_answer_stops_the_paste() {
    with_lab("a_reconnect_after_the_answer_stops_the_paste", |lab| {
        for proven in [true, false] {
            let request = lab.pending();
            if proven {
                lab.prove(&request);
                lab.run_proof();
            }
            reconnect(lab);
            lab.stopped();
        }
    });
}

#[::core::prelude::v1::test]
fn keys_and_drops_after_a_drop_follow_its_path() {
    with_lab("keys_and_drops_after_a_drop_follow_its_path", |lab| {
        lab.view(|view| view["windows"][0]["focused_block_id"] = json!("b2"));
        lab.settle();
        let (notes, report) = (lab.typed(&["notes.md"]), lab.typed(&["report.csv"]));

        // A key that Rex hasn't answered holds the paste, and the paste holds the next key.
        lab.key("up");
        let up = lab.request("client.key");
        let status = lab.pending();
        lab.key("enter");
        lab.prove(&status);
        lab.quiet();
        lab.reply(&up, json!({}));
        lab.wrote("b2", &notes);
        lab.typed_key("enter");

        // A copy takes no place in the pane's input, so the key goes on without it.
        let status = lab.pending();
        lab.key("enter");
        lab.quiet();
        lab.reply(&status, json!({"host_id": "h2"}));
        let (mut keys, mut copies) = (0, 0);
        while let Some(request) = lab.next() {
            match request["method"].as_str() {
                Some("client.key") => keys += 1,
                Some(UPLOAD) => copies += 1,
                _ => panic!("{request}"),
            }
            lab.refuse(&request);
        }
        assert_eq!((keys, copies), (1, 1));
        lab.settle();
        lab.notice();

        let first = lab.pending();
        lab.drop_on("b2", &["report.csv"]);
        let second = lab.request("server.status");
        lab.prove(&second);
        lab.quiet();
        lab.prove(&first);
        lab.wrote("b2", &notes);
        lab.wrote("b2", &report);
        lab.settle();
        lab.quiet();
        assert_eq!(lab.notice(), None);
    });
}

#[::core::prelude::v1::test]
fn a_slow_answer_gets_copies_after_a_second() {
    with_lab("a_slow_answer_gets_copies_after_a_second", |lab| {
        let status = lab.pending();
        lab.app.advance_clock(PROVE_WITHIN - Duration::from_millis(1));
        lab.quiet();
        lab.app.advance_clock(Duration::from_millis(1));
        lab.copied("notes.md");
        lab.prove(&status);
        lab.settle();
        lab.quiet();

        let status = lab.pending();
        lab.app.advance_clock(PROVE_WITHIN - Duration::from_millis(1));
        lab.prove(&status);
        let typed = lab.typed(&["notes.md"]);
        lab.wrote("b2", &typed);
        lab.app.advance_clock(PROVE_WITHIN);
        lab.quiet();
    });
}

#[::core::prelude::v1::test]
fn a_target_that_changes_during_the_check_stops_the_paste() {
    with_lab("a_target_that_changes_during_the_check_stops_the_paste", |lab| {
        type Step = fn(&mut Lab<'_>);
        type Change<'a> = &'a dyn Fn(&mut Lab<'_>);
        let gone = |available: bool| {
            move |lab: &mut Lab<'_>| {
                let availability = json!({"state": "unavailable", "reason": "plugin_crashed", "message": "fixture"});
                let payload = if available {
                    json!({"block_id": "b2"})
                } else {
                    json!({"block_id": "b2", "availability": availability})
                };
                lab.ws(|ws, cx| ws.on_block_availability(ws.accepted_epoch(), &payload, cx));
            }
        };
        let (leave, back) = (gone(false), gone(true));
        let visit = |lab: &mut Lab<'_>| {
            for tab in ["w2", "w1"] {
                lab.view(|view| view["active_window_id"] = json!(tab));
            }
        };
        let close = |lab: &mut Lab<'_>| {
            let kept = lab.ws(|ws, _| ws.snapshot().raw().clone());
            lab.view(|view| {
                let layer = &mut view["windows"][0]["layers"][0];
                layer["layout"] = json!({"block_id": "b1"});
                layer["blocks"].as_array_mut().unwrap().pop();
            });
            lab.view(|view| view["windows"] = kept["windows"].clone());
        };
        let moved: Step = |lab| lab.row(1, "host_id", json!("h2"));
        let restored: Step = |lab| lab.row(1, "host_id", json!("h1"));
        let other: Step = |lab| lab.row(1, "creator_name", json!("com.example.browser"));
        let same: Step = |lab| lab.row(1, "creator_name", json!("com.superlogical.terminal"));
        let changes: [(&str, Change<'_>, Change<'_>); 5] = [
            ("another tab and back", &visit, &|_| {}),
            ("closed and back", &close, &|_| {}),
            ("another host", &moved, &restored),
            ("another creator", &other, &same),
            ("unavailable and back", &|lab| (leave(lab), back(lab)).1, &|_| {}),
        ];
        lab.view(|_| {});
        for focused in ["b2", "b1"] {
            let status = lab.pending();
            lab.view(|view| view["windows"][0]["focused_block_id"] = json!(focused));
            lab.prove(&status);
            let typed = lab.typed(&["notes.md"]);
            lab.wrote("b2", &typed);
            lab.settle();
        }
        for (what, change, restore) in changes {
            let status = lab.pending();
            change(lab);
            // A changed row detaches the screen, which stops the paste only until it is attached again.
            lab.ws(|ws, _| attach_screen(ws, "b2"));
            lab.prove(&status);
            lab.settle();
            let notice = lab.notice();
            assert_eq!(notice.as_deref(), Some(DROP_STOPPED), "{what}");
            lab.quiet();
            restore(lab);
            lab.settle();
        }
    });
}

#[::core::prelude::v1::test]
fn a_new_session_or_connection_or_host_stops_the_paste() {
    let changes: [fn(&mut Workspace, &mut Window, &mut Context<Workspace>); 3] = [
        |ws, _, _| show_test_session(ws, "other"),
        |ws, _, _| reinstall_test_control_at_accepted_epoch(ws),
        |ws, window, cx| {
            window.replace_root(cx, |window, cx| {
                test_workspace_root_at(&ws.rt, "unix:///fixture-other.sock", window, cx)
            });
        },
    ];
    with_lab("a_new_session_or_connection_or_host_stops_the_paste", |lab| {
        for change in changes {
            let view = lab.ws(|ws, _| ws.snapshot().raw().clone());
            let status = lab.pending();
            lab.app.update(|cx| lab.window.update(cx, change).unwrap());
            lab.prove(&status);
            lab.stopped();
            lab.ws(|ws, _| {
                if ws.installed_control().is_some() {
                    show_test_session(ws, "fixture");
                    show_test_snapshot(ws, view);
                }
            });
            lab.settle();
        }
    });
}

/// Names with a character that can't be typed, and how a notice shows them.
const UNTYPEABLE: [(&[u8], &str); 3] = [
    (b"line\nbreak.txt", "line\u{fffd}break.txt"),
    ("photo\u{202e}gnp.txt".as_bytes(), "photo\u{fffd}gnp.txt"),
    (b"caf\xe9.txt", "caf\u{fffd}.txt"),
];

#[::core::prelude::v1::test]
fn a_few_files_whose_paths_cannot_be_typed_are_copied_without_asking() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    with_lab("a_few_files_whose_paths_cannot_be_typed_are_copied_without_asking", |lab| {
        let at = lab.center("b2");
        for (name, _) in UNTYPEABLE {
            let file = lab.folder.join(OsStr::from_bytes(name));
            std::fs::write(&file, b"fixture").unwrap();
            lab.drop_at(at, std::slice::from_ref(&file));
            lab.copied(&String::from_utf8_lossy(name));
            // The name itself is plain here, and its folder's isn't.
            let folder = file.with_extension("folder");
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join("inside.txt"), b"fixture").unwrap();
            lab.drop_at(at, &[folder.join("inside.txt")]);
            lab.copied("inside.txt");
            lab.quiet();
        }
    });
}

#[::core::prelude::v1::test]
fn a_folder_or_a_large_drop_without_proof_names_the_upload_that_works() {
    with_lab("a_folder_or_a_large_drop_without_proof_names_the_upload_that_works", |lab| {
        let many = ["notes.md"; upload::MAX_BATCH_FILES + 1];
        for names in [&["fixtures"][..], &["notes.md", "fixtures"], &many] {
            for answer in [Some("h2"), None] {
                lab.drop_on("b2", names);
                let status = lab.request("server.status");
                match answer {
                    Some(host) => lab.reply(&status, json!({"host_id": host})),
                    None => lab.app.advance_clock(PROVE_WITHIN),
                }
                lab.settle();
                assert_eq!(lab.notice().as_deref(), Some(UNSEEN_UPLOAD));
                lab.quiet();
            }
        }
        // Nothing can be uploaded to a pane that Rex's own terminal didn't make.
        lab.row(1, "creator_name", json!("com.example.browser"));
        lab.drop_on("b2", &["fixtures"]);
        lab.settle();
        assert_eq!(lab.notice().as_deref(), Some(UNSEEN));
        lab.row(1, "creator_name", json!("com.superlogical.terminal"));
        // A pane on another machine keeps its own notices.
        lab.row(1, "host", json!("elsewhere"));
        for (names, notice) in
            [(&["fixtures"][..], "Needs a remote terminal pane"), (&many, "Drop up to 16 files at a time.")]
        {
            lab.drop_on("b2", names);
            lab.settle();
            assert_eq!(lab.notice().as_deref(), Some(notice));
        }
        lab.quiet();
    });
}

#[::core::prelude::v1::test]
fn names_that_cannot_be_typed_and_long_drops_type_nothing() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    with_lab("names_that_cannot_be_typed_and_long_drops_type_nothing", |lab| {
        let at = lab.center("b2");
        let (notes, folder) = (lab.folder.join("notes.md"), lab.folder.join("fixtures"));
        for (name, shown) in UNTYPEABLE {
            let file = lab.folder.join(OsStr::from_bytes(name));
            let inside = file.with_extension("folder");
            let within = shown.replace(".txt", ".folder");
            std::fs::create_dir_all(&inside).unwrap();
            let mut many = vec![notes.clone(); upload::MAX_BATCH_FILES];
            many.push(file.clone());
            for (paths, shown) in
                [(vec![folder.clone(), file], shown), (vec![inside.join("..")], &within), (many, shown)]
            {
                lab.drop_at(at, &paths);
                let status = lab.request("server.status");
                lab.prove(&status);
                lab.settle();
                let expected = format!("“{shown}” has a character that can't be typed safely. Nothing was inserted.");
                assert_eq!(lab.notice(), Some(expected));
                lab.quiet();
            }
        }
        let long = lab.folder.join("x".repeat(200));
        lab.drop_at(at, &vec![long; 6_000]);
        let status = lab.request("server.status");
        lab.prove(&status);
        lab.settle();
        assert_eq!(lab.notice().as_deref(), Some(TOO_LONG));
        lab.quiet();
    });
}

#[::core::prelude::v1::test]
fn a_program_that_turns_bracketed_paste_on_during_the_check_gets_one_paste() {
    with_lab("a_program_that_turns_bracketed_paste_on_during_the_check_gets_one_paste", |lab| {
        let status = lab.pending();
        // The drop has its place in the input before the program changes the mode.
        lab.settle();
        lab.ws(|ws, _| ws.terminals.feed_fixture_locally("b2", b"\x1b[?2004h"));
        lab.prove(&status);
        let typed = format!("\x1b[200~{}\x1b[201~", lab.typed(&["notes.md"]));
        lab.wrote("b2", &typed);
    });
}

/// Drops a folder on `target` and expects its path there.
#[track_caller]
fn types_into(lab: &mut Lab<'_>, target: &str) {
    lab.settle();
    let (at, paths, typed) = (lab.center(target), lab.paths(&["fixtures"]), lab.typed(&["fixtures"]));
    lab.enter(at, &paths);
    assert_eq!(lab.outlined(), [target]);
    lab.drop_at(at, &paths);
    let status = lab.request("server.status");
    lab.prove(&status);
    lab.wrote(target, &typed);
    assert_eq!(lab.outlined(), [""; 0]);
    assert_eq!(lab.notice(), None);
    lab.quiet();
}

#[::core::prelude::v1::test]
fn a_drop_types_into_the_quick_terminal() {
    with_lab("a_drop_types_into_the_quick_terminal", |lab| {
        lab.ws(|ws, _| pin_test_quick_tab(ws));
        types_into(lab, "b2");
        types_into(lab, "b1");
    });
}

#[::core::prelude::v1::test]
fn a_drop_types_into_every_kind_of_main_window_pane() {
    let float = json!({"layer_id": "f", "kind": "floating", "bounds": [0.3, 0.2, 0.4, 0.5],
        "layout": {"block_id": "float"}, "blocks": [block("float")]});
    with_lab("a_drop_types_into_every_kind_of_main_window_pane", |lab| {
        lab.view(|view| view["windows"][0]["layers"].as_array_mut().unwrap().push(float));
        types_into(lab, "float");
        lab.view(|view| _ = view["windows"][0]["layers"].as_array_mut().unwrap().pop());
        lab.view(|view| view["windows"][0]["zoomed_block_id"] = json!("b2"));
        types_into(lab, "b2");
        lab.view(|view| view["windows"][0]["zoomed_block_id"] = Value::Null);
        // Another tab in a window of its own makes the main window address its own panes.
        let presenter = lab.ws(|ws, cx| ws.open_test_presenter("w2", cx));
        lab.settle();
        assert!(lab.ws(|ws, _| ws.keeps_main_tab()));
        types_into(lab, "b2");
        lab.app.update(|cx| {
            cx.update_window(presenter, |_, window, cx| {
                window.draw(cx).clear(cx);
                let position = window.bounds().size.center();
                let paths = ExternalPaths([lab.folder.join("notes.md")].into_iter().collect());
                for event in [
                    FileDropEvent::Entered { position, paths },
                    FileDropEvent::Released { id: FileDropId::allocate(), position },
                    FileDropEvent::Submit { position },
                ] {
                    window.dispatch_event(PlatformInput::FileDrop(event), cx);
                }
            })
            .unwrap();
        });
        lab.quiet();
    });
}

#[::core::prelude::v1::test]
fn a_key_before_the_release_does_not_bring_the_outline_back() {
    with_lab("a_key_before_the_release_does_not_bring_the_outline_back", |lab| {
        let (position, paths) = (lab.center("b2"), lab.paths(&["notes.md"]));
        lab.enter(position, &paths);
        assert_eq!(lab.outlined(), ["b2"]);
        lab.key("enter");
        lab.typed_key("enter");
        lab.files([FileDropEvent::Released { id: FileDropId::allocate(), position }]);
        assert_eq!(lab.outlined(), [""; 0]);
        lab.files([FileDropEvent::Pending { position }]);
        assert_eq!(lab.outlined(), [""; 0], "the pointer moves on while the file list is on its way");
        lab.files([FileDropEvent::Submit { position }]);
        let status = lab.request("server.status");
        lab.prove(&status);
        let typed = lab.typed(&["notes.md"]);
        lab.wrote("b2", &typed);
        lab.enter(position, &paths);
        assert_eq!(lab.outlined(), ["b2"], "the next drag has its outline");
        lab.files([FileDropEvent::Exited]);
    });
}

#[::core::prelude::v1::test]
fn the_outline_shows_only_the_pane_that_would_take_the_files() {
    with_lab("the_outline_shows_only_the_pane_that_would_take_the_files", |lab| {
        let nothing = [""; 0];
        let paths = lab.paths(&["notes.md"]);
        let (b1, b2) = (lab.center("b1"), lab.center("b2"));
        let divider = lab.ws(|ws, _| ws.surface.placement.dividers[0].bounds.center());
        for theme in [crate::theme::Theme::kiln(), crate::theme::Theme::paper()] {
            lab.ws(|ws, _| ws.theme = theme);
            lab.enter(b1, &paths);
            assert_eq!(lab.outlined(), ["b1"]);
            lab.files([FileDropEvent::Pending { position: b2 }]);
            assert_eq!(lab.outlined(), ["b2"]);
            for outside in [divider, point(px(-5.), px(-5.))] {
                lab.files([FileDropEvent::Pending { position: outside }]);
                assert_eq!(lab.outlined(), nothing, "at {outside:?}");
            }
            lab.files([FileDropEvent::Pending { position: b2 }]);
            assert_eq!(lab.outlined(), ["b2"]);
            lab.files([FileDropEvent::Exited]);
            assert_eq!(lab.outlined(), nothing);
            // The outline ends with the release, even before the file list is delivered.
            lab.enter(b2, &paths);
            assert_eq!(lab.outlined(), ["b2"]);
            lab.files([FileDropEvent::Released { id: FileDropId::allocate(), position: b2 }]);
            assert_eq!(lab.outlined(), nothing);
            lab.files([FileDropEvent::Exited]);
        }
        // A drag that ends elsewhere can leave without an event for the stage.
        lab.enter(b2, &paths);
        lab.app.update(|cx| lab.window.update(cx, |_, window, cx| cx.stop_active_drag(window)).unwrap());
        assert_eq!(lab.outlined(), nothing);

        // A pane on another machine takes copies, so it is outlined too. A plugin's page takes nothing.
        lab.enter(b2, &paths);
        lab.row(1, "host", json!("elsewhere"));
        assert_eq!(lab.outlined(), ["b2"]);
        lab.row(1, "creator_name", json!("com.example.browser"));
        assert_eq!(lab.outlined(), nothing);
        lab.files([FileDropEvent::Exited]);
        lab.quiet();
    });
}
