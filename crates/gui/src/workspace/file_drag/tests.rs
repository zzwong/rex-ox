mod cross_host;

use futures::{SinkExt, StreamExt};
use ghostty_vt::{Terminal, terminal::Options};
use gpui_kit::TestApp;
use rex_core::{
    control::{API_REVISION, Control},
    pane::Pane,
    stream::DataMsg,
};
use tokio::{
    net::{TcpListener, UnixListener, UnixStream},
    runtime::Runtime,
    sync::mpsc,
};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::workspace::{
    Attachments, Msg, ordered_queue,
    tests::{
        TestPeer, accept_test_peer_with_revision, accept_test_stream_with_revision,
        drag_resize::{down, input, motion, up},
        install_test_mirror, install_test_terminal_control, open_test_workspace, replace_test_terminal_stream,
        script_question_keys::dispatch_key,
        show_test_snapshot, test_terminal_snapshot, test_workspace_root_at, with_test_clipboard_workspace,
    },
};

mod remote_export;

const LISTING: [&str; 7] = [
    "~/Field notes                                             1/6",
    "❯ \u{f07b} fixtures/                    -  Dec 22 03:05  rwxr-xr-x ┃",
    "  \u{f016} notes.md                    10  Dec 22 03:05  rw-r--r-- ┃",
    "  \u{f016} it's here.txt                0  Dec 22 03:05  rw-r--r-- ┃",
    "  \u{f016} line\u{fffd}break.txt              10  Dec 22 03:05  rw-r--r-- ┃",
    "  \u{f016} calibration-records-arc…    10  Dec 22 03:05  rw-r--r-- │",
    "  \u{f016} 写真.png                    10  Dec 22 03:05  rw-r--r-- │",
];
const LINK: &str = "  \u{f0c1} 40 link-file → 02 b25.txt      -  Dec 22 04:58  rwxrwxrwx";
const NOTES: u16 = 2;
const TYPED: &str = "'/lab/Field notes/notes.md' ";
const LEFT: Option<MouseButton> = Some(MouseButton::Left);

fn file(name: &str) -> Value {
    json!({"kind": "file", "name": name, "path": format!("/lab/Field notes/{name}"), "ref": "r", "size": 1})
}

fn items(names: &[&str]) -> Value {
    json!({"items": names.iter().map(|name| file(name)).collect::<Vec<_>>()})
}

enum Peer {
    Tcp(TestPeer),
    Unix(tokio_tungstenite::WebSocketStream<UnixStream>),
}

struct Lab<'a> {
    window: WindowHandle<Workspace>,
    app: &'a mut TestApp,
    rt: Runtime,
    peer: Peer,
    listener: Option<TcpListener>,
    native: bool,
    msgs: mpsc::UnboundedReceiver<Msg>,
    /// Failures the shared input path reported by itself.
    reports: Vec<String>,
}

type Step<'a> = &'a dyn Fn(&mut Lab<'_>);

fn with_lab(name: &str, revision: u64, test: impl FnOnce(&mut Lab<'_>)) {
    with_peer(name, revision, false, test);
}

fn with_peer(name: &str, revision: u64, local: bool, test: impl FnOnce(&mut Lab<'_>)) {
    with_route(name, revision, local, local, test);
}

fn with_route(name: &str, revision: u64, local: bool, native: bool, test: impl FnOnce(&mut Lab<'_>)) {
    with_test_clipboard_workspace(module_path!(), name, |window, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let socket = local.then(|| crate::test_socket::socket_dir(&["rex.sock"]));
        let (ctl, events, peer, endpoint, listener) = rt.block_on(async {
            if let Some(socket) = &socket {
                let path = socket.path().join("rex.sock");
                let endpoint = format!("unix://{}", path.display());
                let listener = UnixListener::bind(path).unwrap();
                let (ctl, peer) = tokio::join!(Control::connect(&endpoint), async {
                    let stream = listener.accept().await.unwrap().0;
                    accept_test_stream_with_revision(stream, false, 1_048_576, "fixture", revision).await
                });
                let (ctl, events) = ctl.unwrap();
                return (ctl, events, Peer::Unix(peer), endpoint, None);
            }
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let (ctl, peer) =
                tokio::join!(Control::connect(&endpoint), accept_test_peer_with_revision(&listener, false, revision));
            let (ctl, events) = ctl.unwrap();
            (ctl, events, Peer::Tcp(peer), endpoint, Some(listener))
        });
        let (tx, msgs) = mpsc::unbounded_channel();
        app.update(|cx| {
            // Data streams must open on the same synthetic endpoint as the control connection.
            window.update(cx, |_, window, cx| {
                window.replace_root(cx, |window, cx| test_workspace_root_at(rt.handle(), &endpoint, window, cx));
            }).unwrap();
            window
                .update(cx, |ws, window, cx| {
                    if local {
                        ws.local_server = endpoint.clone();
                    } else if native {
                        ws.local_server = "unix:///lab/local.sock".into();
                    }
                    let reports = tx.clone();
                    install_test_terminal_control(ws, ctl, rt.handle().clone(), move |report| {
                        let _ = reports.send(Msg::Status(report));
                    });
                    ws.msg_tx = tx;
                    ws.settings.focus_follows_mouse = true;
                    // An animation would redraw a pane that nothing else wakes.
                    ws.settings.animation_style = crate::settings::AnimationStyle::Off;
                    ws.settings.smooth_terminal_resizing = false;
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                    ws.settings.pane_headers = crate::settings::HeaderMode::Always;
                    let shell = json!({"flavor": session::SHELL_FLAVOR, "ui": ["terminal"], "host_id": "h1",
                        "owner": "fixture", "drop": ["file", "directory"]});
                    let block = |id: &str, flavor: &str| {
                        let mut block = shell.clone();
                        block["block_id"] = json!(id);
                        block["flavor"] = json!(flavor);
                        block["drag"] = json!(flavor == FILE_BROWSER);
                        // Before plugin panes, the same listing could only be text in a terminal.
                        if revision == 31 && flavor == FILE_BROWSER {
                            block["flavor"] = json!(session::SHELL_FLAVOR);
                            block["creator_name"] = json!("com.superlogical.terminal");
                        } else if local && flavor == FILE_BROWSER {
                            block["creator_name"] = json!("com.superlogical.fs");
                        }
                        block
                    };
                    let split = |before: Value, after: Value| {
                        json!({"split": {"direction": "horizontal", "ratio": 0.5, "before": before, "after": after}})
                    };
                    let mut view = json!({"session_id": "fixture", "revision": 1,
                        "active_window_id": "w1", "windows": [{"window_id": "w1", "focused_block_id": "files", "layers": [{
                            "layer_id": "base", "kind": "tiled",
                            "blocks": [block("files", FILE_BROWSER), block("shell", session::SHELL_FLAVOR),
                                block("other", FILE_BROWSER), block("second", session::SHELL_FLAVOR)],
                            "layout": split(json!({"block_id": "files"}),
                                split(json!({"split": {"direction": "vertical", "ratio": 0.5,
                                    "before": {"block_id": "shell"}, "after": {"block_id": "second"}}}),
                                    json!({"block_id": "other"}))),
                        }]}, {"window_id": "w2", "focused_block_id": "away", "layers": [{
                            "layer_id": "base2", "kind": "tiled", "blocks": [block("away", session::SHELL_FLAVOR)],
                            "layout": {"block_id": "away"},
                        }]}]});
                    rex_core::block_view::stamp_rows(&mut view, revision);
                    show_test_snapshot(ws, view);
                    for block in ["files", "shell", "other", "second"] {
                        let mut terminal =
                            Terminal::new(Options { cols: 61, rows: 12, max_scrollback: 0 }).unwrap();
                        if ["files", "other"].contains(&block) {
                            terminal.vt_write(LISTING.join("\r\n").as_bytes());
                            terminal.vt_write(b"\x1b[?1002h\x1b[?1006h");
                        }
                        install_test_mirror(ws, block, Pane::for_terminal(terminal).unwrap());
                        ws.terminals.install_test_follower(block);
                    }
                    let (jobs, rx) = ordered_queue::channel();
                    ws.ordered_tx = Some(jobs);
                    let ctl = ws.installed_control().unwrap().clone();
                    let attachments = Attachments::new(ctl.clone(), ws.accepted_epoch(), "fixture".into());
                    let replies = ws.msg_tx.clone();
                    ws.rt.spawn(ordered_queue::run_ordered(rx, ctl, attachments, replies, ws.incarnation()));
                    ws.fetch_pane_drop_methods();
                    ws.surface.focus.focus(window, cx);
                })
                .unwrap();
        });
        let mut lab = Lab { window, app, rt, peer, listener, native, msgs, reports: Vec::new() };
        let help = lab.request();
        assert_eq!(help["method"], "help.all");
        let methods = ["session.view", "session.move_block", "session.focus_block"].map(|name| json!({"name": name}));
        lab.reply(
            &help,
            json!({"methods": methods,
                "block_types": [{"methods": [{"name": "drag", "invoke": {"method": METHOD}}]}]}),
        );
        if revision >= MIN_REVISION {
            let status = lab.request();
            assert_eq!(status["method"], "server.status");
            lab.pump();
            assert!(lab.ws(|ws, _| ws.pane_drop_capabilities().move_block), "pane drags must not wait for the host");
            lab.reply(&status, json!({"host_id": "h1"}));
        }
        lab.settle();
        test(&mut lab);
        drop(events);
    });
}

impl Lab<'_> {
    fn ws<R>(&mut self, f: impl FnOnce(&mut Workspace, &mut Context<Workspace>) -> R) -> R {
        self.app.update(|cx| self.window.update(cx, |ws, _, cx| f(ws, cx)).unwrap())
    }

    fn pump(&mut self) {
        self.app.run_until_parked();
        while let Ok(msg) = self.msgs.try_recv() {
            if let Msg::Status(report) = &msg {
                self.reports.push(report.clone());
            }
            self.ws(|ws, cx| ws.on_msg(msg, cx));
        }
    }

    fn settle(&mut self) {
        for _ in 0..5 {
            self.pump();
            self.rt.block_on(async { tokio::time::sleep(Duration::from_millis(10)).await });
        }
        self.pump();
        let window = self.window.into();
        self.app.update(|cx| cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx)).unwrap());
        // A pane shown with a new focus takes input two frames later.
        for _ in 0..2 {
            self.app.update(|cx| _ = cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx)).unwrap());
        }
        self.pump();
    }

    fn next(&mut self) -> Option<Value> {
        loop {
            self.pump();
            let wait = Duration::from_millis(60);
            let frame = self.rt.block_on(async {
                tokio::time::timeout(wait, async {
                    match &mut self.peer {
                        Peer::Tcp(peer) => peer.next().await,
                        Peer::Unix(peer) => peer.next().await,
                    }
                })
                .await
            });
            let request: Value = serde_json::from_str(&frame.ok()??.ok()?.into_text().ok()?).ok()?;
            let query = request["method"] == "block.method"
                && !matches!(
                    request["payload"]["method"].as_str(),
                    Some(
                        "write"
                            | "com.superlogical.fs.download_begin"
                            | "com.superlogical.terminal.upload_begin"
                            | METHOD
                    )
                );
            let read = request["method"] == "session.view";
            let mirror = request["method"] == "data.connect" && request["payload"]["data_ref_id"] == "terminal";
            if !query && !read && !mirror {
                return Some(request);
            }
            let view = if read { self.ws(|ws, _| ws.snapshot().raw().clone()) } else { json!({}) };
            self.reply(&request, view);
        }
    }

    #[track_caller]
    fn request(&mut self) -> Value {
        (0..20).find_map(|_| self.next()).expect("no request")
    }

    #[track_caller]
    fn write(&mut self, block: &str, data: &str) -> Value {
        let request = self.request();
        assert_eq!(request["payload"]["method"], "write", "{request}");
        assert_eq!(request["payload"]["block_id"], block);
        assert_eq!(request["payload"]["args"]["data"], data);
        request
    }

    #[track_caller]
    fn wrote(&mut self, block: &str, data: &str) {
        let request = self.write(block, data);
        self.reply(&request, json!({}));
    }

    #[track_caller]
    fn quiet(&mut self) {
        assert_eq!(self.next(), None);
        self.settle();
        self.ws(|ws, _| {
            assert!(ws.surface.file_drag.is_none());
            assert!(!matches!(ws.surface.drag, Some(Drag::File)));
            assert_eq!(ws.chosen_pane(), Some("files"));
        });
    }

    fn answer(&mut self, request: &Value, result: Value) {
        let mut reply = json!({"type": "response", "id": request["id"], "seq": 0});
        reply.as_object_mut().unwrap().extend(result.as_object().unwrap().clone());
        let message = Message::text(reply.to_string());
        match &mut self.peer {
            Peer::Tcp(peer) => self.rt.block_on(peer.send(message)).unwrap(),
            Peer::Unix(peer) => self.rt.block_on(peer.send(message)).unwrap(),
        }
    }

    fn reply(&mut self, request: &Value, payload: Value) {
        self.answer(request, json!({"payload": payload}));
    }

    fn input(&mut self, events: impl IntoIterator<Item = PlatformInput>) {
        if self.native {
            for event in events {
                self.app.simulate_platform_input(self.window.into(), event);
            }
        } else {
            self.app.update(|cx| input(self.window, cx, events));
        }
        self.pump();
    }

    fn key(&mut self, key: &'static str) {
        self.app.update(|cx| dispatch_key(self.window, cx, Keystroke::parse(key).unwrap()));
        self.pump();
    }

    fn row(&mut self, line: u16) -> Point<Pixels> {
        self.ws(|ws, _| ws.surface.painted_grids["files"].cell_center(6, line))
    }

    fn center(&mut self, block: &str) -> Point<Pixels> {
        self.ws(|ws, _| ws.painted_bounds(block).unwrap().center())
    }

    fn feed(&mut self, block: &str, bytes: &str) {
        self.ws(|ws, _| ws.terminals.feed_fixture_locally(block, bytes.as_bytes()));
    }

    /// Presses a row, and returns the lookup once the browser has the press.
    #[track_caller]
    fn press(&mut self, line: u16) -> Value {
        let at = self.row(line);
        self.input([motion(at, None), down(at)]);
        self.pressed(line)
    }

    #[track_caller]
    fn pressed(&mut self, line: u16) -> Value {
        let press = self.write("files", &format!("\x1b[<0;7;{}M", line + 1));
        assert_eq!(self.next(), None, "the lookup must wait for the press");
        self.reply(&press, json!({}));
        // The browser marks the pressed row and renumbers its counter.
        self.feed("files", &format!("\x1b[2;1H \x1b[{};1H❯\x1b[1;59H{line}", line + 1));
        let lookup = self.request();
        assert_eq!(lookup["method"], METHOD);
        assert_eq!(
            lookup["payload"],
            json!({"session_id": "fixture", "block_id": "files", "args": {"at": {"x": 6, "y": line}}})
        );
        lookup
    }

    /// Presses a row and carries it over the shell with Rex's answer in hand.
    #[track_caller]
    fn carry(&mut self, line: u16, answer: Value) -> Point<Pixels> {
        self.carry_to("shell", line, answer)
    }

    #[track_caller]
    fn carry_to(&mut self, block: &str, line: u16, answer: Value) -> Point<Pixels> {
        let lookup = self.press(line);
        let (near, shell) = (self.row(line) + point(px(3.), px(0.)), self.center(block));
        self.input([motion(near, LEFT)]);
        assert!(!self.ws(|ws, _| matches!(ws.surface.drag, Some(Drag::File))), "below the threshold");
        self.input([motion(shell, LEFT)]);
        self.wrote("files", &format!("\x1b[<0;7;{}m", line + 1));
        self.reply(&lookup, answer);
        self.settle();
        let idle = |ws: &Workspace| ws.surface.file_drag.as_ref().is_none_or(|drag| drag.timer.is_none());
        assert!(self.ws(|ws, _| idle(ws)), "an answered drag has nothing left to wake for");
        shell
    }

    /// Lets go of a row over the shell before Rex answers.
    #[track_caller]
    fn flick(&mut self) -> Value {
        let lookup = self.press(NOTES);
        let shell = self.center("shell");
        self.input([up(shell)]);
        self.wrote("files", "\x1b[<0;7;3m");
        self.settle();
        assert!(self.ws(|ws, _| matches!(ws.surface.file_drag.as_ref().unwrap().phase, Phase::Released { .. })));
        lookup
    }

    /// Drops `notes.md` on a shell, and returns the paste Rex has yet to answer.
    #[track_caller]
    fn drop_on(&mut self, block: &str) -> Value {
        let at = self.carry_to(block, NOTES, items(&["notes.md"]));
        self.input([up(at)]);
        self.write(block, TYPED)
    }

    fn notice(&mut self) -> Option<String> {
        self.settle();
        self.ws(|ws, _| {
            ws.toast.take().map(|toast| {
                let text = toast.text.to_string();
                assert_eq!(toast.accessible_message, Some(text.as_str()), "screen readers must hear it");
                text
            })
        })
    }

    /// Shows a changed view the way a server event does, and returns its revision.
    fn view(&mut self, change: impl FnOnce(&mut Value)) -> u64 {
        let revision = self.show(change);
        self.settle();
        revision
    }

    fn show(&mut self, change: impl FnOnce(&mut Value)) -> u64 {
        self.ws(|ws, cx| {
            let mut view = ws.snapshot().raw().clone();
            let revision = view["revision"].as_u64().unwrap() + 1;
            view["revision"] = json!(revision);
            change(&mut view);
            let (control_id, connection) = (ws.incarnation(), ws.accepted_epoch());
            ws.on_msg(Msg::View { control_id, connection, session: "fixture".into(), view }, cx);
            assert_eq!(ws.snapshot().revision(), revision);
            revision
        })
    }

    fn set(&mut self, block: usize, key: &str, value: Value) {
        self.view(|view| view["windows"][0]["layers"][0]["blocks"][block][key] = value);
    }

    fn focus(&mut self, block: &str) -> u64 {
        self.view(|view| view["windows"][0]["focused_block_id"] = json!(block))
    }

    /// Reports each state in turn, with no frame between them.
    fn available(&mut self, block: &str, states: &[bool]) {
        self.ws(|ws, cx| {
            for &available in states {
                let gone = json!({"state": "unavailable", "reason": "plugin_crashed", "message": "fixture"});
                let payload = if available {
                    json!({"block_id": block})
                } else {
                    json!({"block_id": block, "availability": gone})
                };
                ws.on_block_availability(ws.accepted_epoch(), &payload, cx);
            }
        });
    }

    /// Clicks a pane that doesn't have the focus, and returns the request to focus it.
    #[track_caller]
    fn refocus(&mut self, block: &str, at: Point<Pixels>) -> Value {
        self.input([motion(at, None), down(at)]);
        let focus = self.request();
        assert_eq!((&focus["method"], &focus["payload"]["block_id"]), (&json!("session.focus_block"), &json!(block)));
        focus
    }

    /// Delivers a stream message the way the pane's own follower does.
    fn stream(&mut self, block: &str, message: DataMsg) {
        self.ws(|ws, _| {
            let data = ws.terminals.test_follower(block).data(message);
            ws.on_data(data, std::convert::identity);
        });
    }

    fn reopen(&mut self, block: &str) {
        let text = if block == "files" { LISTING.join("\r\n") + "\x1b[?1002h\x1b[?1006h" } else { String::new() };
        let snapshot = test_terminal_snapshot(61, 12, text.as_bytes());
        self.ws(|ws, _| replace_test_terminal_stream(ws, block, snapshot));
    }

    fn commit(&mut self, text: &str) {
        self.app.update(|cx| {
            self.window.update(cx, |ws, window, cx| ws.replace_text_in_range(None, text, window, cx)).unwrap();
        });
        self.pump();
    }

    fn paints(&mut self, check: impl Fn(&Quad, f32) -> bool) -> bool {
        self.settle();
        self.app.update(|cx| {
            let window = |window: &mut Window| (window.painted_quads(), window.scale_factor());
            let (quads, scale) = self.window.update(cx, |_, w, _| window(w)).unwrap();
            quads.iter().any(|quad| check(quad, scale))
        })
    }
}

fn rows(line: &str) -> BrowserRows {
    BrowserRows::new(line, LISTING[0]).unwrap()
}

#[::core::prelude::v1::test]
fn the_answer_must_name_the_row_as_the_browser_draws_it() {
    for (line, name, drawn) in [
        ("  F notes.md", "notes.md", true),
        ("  F notes.md", "notes", false),
        ("  F notes.md", "report.csv", false),
        ("  F notes.md", "notes.md.old", false),
        ("  F notes.md       1.2K  Dec 22 2025  rw-r--r-- ┃", "notes.md", true),
        ("  F notes.md  2nd copy", "notes.md", true),
        ("  F trailing.txt   ", "trailing.txt ", true),
        ("  F notes.md│", "notes.md", true),
        ("  F notes.md│ ", "notes.md", false),
        (LISTING[1], "fixtures", true),
        ("  F line\u{fffd}break.txt", "line\nbreak.txt", true),
        ("  F line\u{fffd}break.txt", "line break.txt", false),
        ("❯ F 日本語-w…     10 ┃", "日本語-wide.txt", true),
        ("❯ F 日本語-w…     10 ┃", "日本語-x.txt", false),
        ("  F notes…", "notes…", true),
        ("  F notes…", "notes-old.md", true),
        ("  F …", "notes.md", false),
        (LINK, "40 link-file", true),
        (LINK, "02 b25.txt", false),
        ("  \u{f0c1} 40 link-file…     -", "40 link-file", true),
        ("  \u{f0c1} 40 link-fil…", "40 link-file", true),
    ] {
        assert_eq!(rows(line).draws(name), drawn, "{name:?} in {line:?}");
    }
    let moved = BrowserRows::new(&LISTING[2].replacen(' ', "❯", 1), &LISTING[0].replace("1/6", "2/6"));
    assert_eq!(moved.unwrap(), rows(LISTING[2]));
    for first in [LISTING[0].replace("1/6", "1/7"), LISTING[0].replace("Field", "Other")] {
        assert_ne!(BrowserRows::new(LISTING[2], &first).unwrap(), rows(LISTING[2]));
    }
    let hidden = |at| BrowserRows::new(LISTING[2], &format!("~   {at}/2 · 1 hidden"));
    assert_eq!(hidden(1), hidden(2));
    assert_eq!(BrowserRows::new(LISTING[0], LISTING[0]), None);
}

#[::core::prelude::v1::test]
fn every_path_must_be_in_the_folder_the_first_line_shows() {
    for (first, path, held) in [
        ("~/field      7/76", "/home/lab/field/a.md", true),
        ("~/field      7/76", "/home/lab/other/a.md", false),
        ("~/field      7/76", "/home/lab/infield/a.md", false),
        ("~/field      7/76", "/home/lab/field/deeper/a.md", false),
        ("~   1/2 · 1 hidden", "/home/lab/a.md", true),
        ("/lab/Field notes 1/6", "/lab/Field notes/a.md", true),
        ("/lab/Field notes 1/6", "/srv/lab/Field notes/a.md", false),
        ("/ 1/6", "/a.md", true),
        ("…/Field notes 1/6", "/lab/Field notes/a.md", true),
        ("…/Field notes 1/6", "/lab/Other notes/a.md", false),
        ("/lab/Fie… 1/6", "/lab/Field notes/a.md", true),
        ("/lab/Fie… 1/6", "/lab/Other notes/a.md", false),
        ("~/Fie… 1/6", "/home/lab/Field notes/a.md", true),
        ("~/Fie… 1/6", "/home/lab/Other notes/a.md", false),
        ("~/field 7/76", "field/a.md", false),
        ("~/field 7/76", "a.md", false),
    ] {
        assert_eq!(BrowserRows::new(LISTING[2], first).unwrap().holds(path), held, "{path:?} in {first:?}");
    }
    let mut mixed = items(&["notes.md", "report.csv"]);
    assert!(dragged_files(&mixed, &rows(LISTING[2])).is_some());
    mixed["items"][1]["path"] = json!("/lab/Other notes/report.csv");
    assert!(dragged_files(&mixed, &rows(LISTING[2])).is_none());
}

#[::core::prelude::v1::test]
fn the_chip_names_what_is_dragged() {
    let chip_for = |kind: &str, names: &[&str]| {
        let files: Vec<_> = names
            .iter()
            .map(|name| Dragged { kind: kind.into(), name: (*name).into(), path: format!("/lab/{name}") })
            .collect();
        chip(&files)
    };
    assert!(matches!(chip_for("file", &["notes.md"]), (IconName::File, name) if name == "notes.md"));
    assert!(matches!(chip_for("directory", &["fixtures"]), (IconName::Folder, name) if name == "fixtures"));
    assert!(matches!(chip_for("file", &["notes.md", "a.csv"]), (IconName::Layers2, name) if name == "2 items"));
    let long = "calibration-records-archive-for-lab-alpha.csv";
    assert_eq!(chip_for("file", &[long]).1, long);
}

#[::core::prelude::v1::test]
fn a_drag_types_the_quoted_path_into_the_shell_and_keeps_focus() {
    with_lab("a_drag_types_the_quoted_path_into_the_shell_and_keeps_focus", API_REVISION, |lab| {
        let long = "calibration-records-archive-2026.csv";
        for (line, name, typed) in [
            (NOTES, "notes.md", "'/lab/Field notes/notes.md' ".to_owned()),
            (3, "it's here.txt", r"'/lab/Field notes/it'\''s here.txt' ".to_owned()),
            (5, long, format!("'/lab/Field notes/{long}' ")),
            (6, "写真.png", "'/lab/Field notes/写真.png' ".to_owned()),
        ] {
            let shell = lab.carry(line, items(&[name]));
            // The browser never gets this key, and the pointer stays where it is.
            lab.key("up");
            lab.input([up(shell)]);
            lab.wrote("shell", &typed);
            // Moving on inside the shell must not focus it.
            lab.input([motion(shell + point(px(9.), px(9.)), None)]);
            std::thread::sleep(Duration::from_millis(80));
            lab.app.advance_clock(Duration::from_secs(1));
            lab.quiet();
            assert_eq!(lab.notice(), None);
        }
        lab.feed("shell", "\x1b[?2004h");
        let folder = json!({"items": [{"kind": "directory", "name": "fixtures", "path": "/lab/Field notes/fixtures"}]});
        let shell = lab.carry(1, folder);
        lab.input([up(shell)]);
        lab.wrote("shell", "\x1b[200~'/lab/Field notes/fixtures' \x1b[201~");
        lab.quiet();
        let shell = lab.carry(NOTES, items(&["report.csv", "notes.md"]));
        lab.input([up(shell)]);
        lab.wrote("shell", "\x1b[200~'/lab/Field notes/report.csv' '/lab/Field notes/notes.md' \x1b[201~");
        lab.quiet();
    });
}

#[::core::prelude::v1::test]
fn leaving_the_window_cancels_a_remote_drag_even_if_the_path_exists_here() {
    with_lab("leaving_the_window_cancels_a_remote_drag_even_if_the_path_exists_here", API_REVISION, |lab| {
        // Both panes match server.status, but the control connection is TCP.
        lab.native = true;
        lab.app.set_file_drag_result(lab.window.into(), true);
        lab.set(0, "creator_name", json!("com.superlogical.fs"));
        let folder = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("Field notes");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("notes.md");
        std::fs::write(&path, b"x").unwrap();
        let mut answer = items(&["notes.md"]);
        answer["items"][0]["path"] = json!(path);
        let shell = lab.center("shell");
        let outside = point(px(-10.), shell.y);
        for late in [false, true] {
            let lookup = lab.press(NOTES);
            lab.input([motion(shell, LEFT)]);
            lab.wrote("files", "\x1b[<0;7;3m");
            if !late {
                lab.reply(&lookup, answer.clone());
                lab.settle();
                assert!(lab.ws(|ws, _| matches!(ws.surface.file_drag.as_ref().unwrap().answer, Answer::Files(_))));
            }
            lab.input([motion(outside, LEFT)]);
            assert!(!lab.app.update(|cx| cx.has_active_drag()));
            assert!(lab.app.file_drag_offers(lab.window.into()).is_empty());
            lab.input([PlatformInput::MouseExited(MouseExitEvent {
                position: outside,
                pressed_button: LEFT,
                ..Default::default()
            })]);
            if late {
                lab.reply(&lookup, answer.clone());
            }
            lab.settle();
            assert!(lab.ws(|ws, _| ws.surface.file_drag.is_none()));
            lab.input([motion(shell, LEFT), up(shell)]);
            lab.quiet();
        }
    });
}

fn with_local_file(name: &str, test: impl FnOnce(&mut Lab<'_>, &Path, Value)) {
    with_peer(name, API_REVISION, true, |lab| {
        use std::os::unix::fs::PermissionsExt;

        let folder = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("Field notes");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("notes.md");
        std::fs::write(&path, b"x").unwrap();
        let mut answer = items(&["notes.md"]);
        answer["items"][0]["path"] = json!(path);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        lab.app.set_file_drag_result(lab.window.into(), true);
        test(lab, &path, answer);
    });
}

impl Lab<'_> {
    fn prove_export(&mut self, answer: Value) -> Point<Pixels> {
        let shell = self.carry(NOTES, answer);
        let request = self.request();
        assert_eq!(request["method"], "server.status");
        self.reply(&request, json!({"host_id": "h1", "pid": std::process::id()}));
        self.settle();
        shell
    }

    fn outside(&mut self) {
        self.input([motion(point(px(-10.), px(40.)), LEFT)]);
    }
}

#[::core::prelude::v1::test]
fn native_copy_takes_one_path_and_consumes_the_trailing_release() {
    with_local_file("native_copy_takes_one_path_and_consumes_the_trailing_release", |lab, path, answer| {
        let shell = lab.prove_export(answer);
        lab.app.advance_clock(Duration::from_secs(3));
        lab.input([PlatformInput::MouseExited(gpui_kit::MouseExitEvent {
            position: point(px(-1.), px(40.)),
            pressed_button: LEFT,
            modifiers: Default::default(),
        })]);
        assert!(lab.app.file_drag_offers(lab.window.into()).is_empty());
        lab.outside();
        assert!(lab.ws(|ws, _| ws.surface.file_drag.is_none()));
        lab.outside();
        lab.input([motion(shell, LEFT), up(shell)]);
        lab.quiet();
        assert_eq!(lab.app.file_drag_offers(lab.window.into()), [(path.to_owned(), false)]);
        assert_eq!(std::fs::read(path).unwrap(), b"x");
    });
}

#[::core::prelude::v1::test]
fn a_refused_handoff_does_not_retry_or_break_the_shell_drop() {
    with_local_file("a_refused_handoff_does_not_retry_or_break_the_shell_drop", |lab, path, answer| {
        lab.app.set_file_drag_result(lab.window.into(), false);
        let shell = lab.prove_export(answer);
        lab.outside();
        lab.outside();
        lab.input([motion(shell, LEFT), up(shell)]);
        lab.wrote("shell", &(dirs::shell_word(path.to_str().unwrap()) + " "));
        lab.quiet();
        assert_eq!(lab.app.file_drag_offers(lab.window.into()), [(path.to_owned(), false)]);
    });
}

#[::core::prelude::v1::test]
fn a_guest_or_untrusted_source_never_arms_export() {
    with_local_file("a_guest_or_untrusted_source_never_arms_export", |lab, _, _| {
        for (key, value, original) in [
            ("host", json!("guest"), Value::Null),
            ("host_id", json!(""), json!("h1")),
            ("creator_name", json!("com.superlogical.terminal"), json!("com.superlogical.fs")),
        ] {
            lab.set(0, key, value);
            let row = lab.row(NOTES);
            lab.input([motion(row, None), down(row)]);
            assert!(lab.ws(|ws, _| ws.surface.file_drag.as_ref().is_none_or(|drag| drag.export.is_none())));
            lab.input([up(row)]);
            lab.wrote("files", "\x1b[<0;7;3M");
            lab.wrote("files", "\x1b[<0;7;3m");
            lab.quiet();
            lab.set(0, key, original);
        }
        assert!(lab.app.file_drag_offers(lab.window.into()).is_empty());
    });
}

#[::core::prelude::v1::test]
fn a_late_or_wrong_server_answer_cannot_export() {
    with_local_file("a_late_or_wrong_server_answer_cannot_export", |lab, _, answer| {
        for status in [
            json!({"host_id":"h1"}),
            json!({"host_id":"h2", "pid": std::process::id()}),
            json!({"host_id":"h1", "pid": u32::MAX}),
            // The process named by a forwarded reply need not own the accepted Unix socket.
            json!({"host_id":"h1", "pid": std::os::unix::process::parent_id()}),
            json!({"host_id":"h1", "pid": std::process::id()}),
        ] {
            lab.carry(NOTES, answer.clone());
            let request = lab.request();
            assert_eq!(request["method"], "server.status");
            if status["host_id"] == "h1" && status["pid"] == std::process::id() {
                lab.outside();
            }
            lab.reply(&request, status);
            lab.settle();
            lab.outside();
            lab.key("escape");
            lab.input([up(point(px(-1.), px(40.)))]);
            lab.quiet();
        }
        assert!(lab.app.file_drag_offers(lab.window.into()).is_empty());
    });
}

#[::core::prelude::v1::test]
fn export_rechecks_the_original_claim_row_and_inode() {
    with_local_file("export_rechecks_the_original_claim_row_and_inode", |lab, path, answer| {
        for change in ["escape", "expired", "creator", "row", "inode", "symlink", "endpoint"] {
            let shell = lab.prove_export(answer.clone());
            match change {
                "escape" => lab.key("escape"),
                "expired" => lab.app.advance_clock(super::export::DRAG_LIFETIME),
                "creator" => lab.set(0, "creator_name", json!("com.example.browser")),
                "row" => lab.feed("files", "\x1b[3;5Hother.md"),
                "inode" | "symlink" => {
                    let old = path.with_file_name("old");
                    std::fs::rename(path, &old).unwrap();
                    if change == "inode" {
                        std::fs::write(path, b"x").unwrap();
                    } else {
                        std::os::unix::fs::symlink(&old, path).unwrap();
                    }
                }
                _ => lab.ws(|ws, _| ws.local_server = "unix:///lab/other.sock".into()),
            }
            lab.outside();
            if lab.ws(|ws, _| ws.surface.file_drag.is_some()) {
                lab.key("escape");
            }
            lab.input([up(shell)]);
            lab.quiet();
            assert!(lab.app.file_drag_offers(lab.window.into()).is_empty(), "{change}");
            match change {
                "creator" => lab.set(0, "creator_name", json!("com.superlogical.fs")),
                "row" => {
                    lab.feed("files", &format!("\x1b[H{}", LISTING.join("\r\n")));
                    lab.settle();
                }
                "inode" | "symlink" => std::fs::rename(path.with_file_name("old"), path).unwrap(),
                _ => {}
            }
        }
    });
}

#[::core::prelude::v1::test]
fn a_link_types_its_own_path_and_a_broken_one_types_nothing() {
    with_lab("a_link_types_its_own_path_and_a_broken_one_types_nothing", API_REVISION, |lab| {
        lab.feed("files", &format!("\x1b[8;1H{LINK}"));
        lab.settle();
        let shell = lab.carry(7, items(&["40 link-file"]));
        lab.input([up(shell)]);
        lab.wrote("shell", "'/lab/Field notes/40 link-file' ");
        lab.quiet();
        assert_eq!(lab.notice(), None);

        for over in ["shell", "other"] {
            let (lookup, at) = (lab.press(7), lab.center(over));
            lab.input([motion(at, LEFT)]);
            lab.wrote("files", "\x1b[<0;7;8m");
            let error = json!({"code": "refused", "message": "the link leads nowhere", "status": 403});
            lab.answer(&lookup, json!({"payload": {"items": []}, "error": error}));
            lab.settle();
            assert!(lab.ws(|ws, _| {
                let drag = ws.surface.file_drag.as_ref().unwrap();
                matches!(drag.answer, Answer::Refused(NOT_INSERTED)) && drag.timer.is_none()
            }));
            lab.input([up(at)]);
            lab.quiet();
            assert_eq!(lab.notice().as_deref(), (over == "shell").then_some(NOT_INSERTED));
        }
    });
}

#[::core::prelude::v1::test]
fn the_chip_and_outline_follow_the_drag() {
    with_lab("the_chip_and_outline_follow_the_drag", API_REVISION, |lab| {
        for theme in [Theme::kiln(), Theme::paper()] {
            let ink = alpha(DROP_BLUE, if theme.dark { 1.0 } else { LIGHT_DROP_ALPHA });
            let raised = color(theme.raised);
            lab.ws(|ws, _| ws.theme = theme);
            let marks = |lab: &mut Lab<'_>| {
                let chip = lab.paints(|quad, scale| {
                    quad.bounds.size.height == px(26.).scale(scale) && quad.background.as_solid() == Some(raised)
                });
                (chip, lab.paints(|quad, _| quad.border_color == ink))
            };
            let shell = lab.carry(NOTES, items(&["notes.md"]));
            assert_eq!(marks(lab), (true, true));
            let (files, other) = (lab.center("files"), lab.center("other"));
            let header = lab.ws(|ws, _| ws.painted_bounds("shell").unwrap().origin) + point(px(20.), px(8.));
            for at in [files, other, header] {
                lab.input([motion(at, LEFT)]);
                assert_eq!(marks(lab), (true, false), "at {at:?}");
            }
            lab.input([motion(shell, LEFT)]);
            assert_eq!(marks(lab), (true, true));
            lab.key("up");
            assert_eq!(marks(lab), (true, true), "an ignored key must not end hover");
            lab.key("escape");
            assert_eq!(marks(lab), (false, false));
            lab.input([up(shell)]);

            let lookup = lab.press(NOTES);
            lab.input([motion(shell, LEFT)]);
            lab.wrote("files", "\x1b[<0;7;3m");
            assert_eq!(marks(lab), (false, false));
            lab.app.advance_clock(FILE_CHECK_DELAY);
            assert_eq!(marks(lab), (true, false), "Checking…");
            lab.reply(&lookup, json!({}));
            assert_eq!(marks(lab), (false, false));
            lab.input([up(shell)]);
            lab.quiet();
        }
    });
}

/// The reports clicks, a small move across a cell edge and a drag write, with the lookups left out.
fn reports(lab: &mut Lab<'_>, count: usize) -> (Vec<String>, usize) {
    let (center, shell) = (lab.row(NOTES), lab.center("shell"));
    let edge = (lab.ws(|ws, _| ws.surface.painted_grids["files"].cell_center(7, NOTES)) + center) / 2.;
    let (at, near) = (edge - point(px(1.), px(0.)), edge + point(px(1.), px(0.)));
    let press = |count| {
        let PlatformInput::MouseDown(ev) = down(at) else { unreachable!() };
        PlatformInput::MouseDown(MouseDownEvent { click_count: count, ..ev })
    };
    lab.input([press(1), motion(near, LEFT), up(near), press(1), up(at), press(2), up(at)]);
    lab.input([press(1), motion(shell, LEFT), up(shell)]);
    let (mut writes, mut lookups) = (Vec::new(), 0);
    // A busy machine can go quiet before the last report arrives.
    while let Some(request) = if writes.len() < count { Some(lab.request()) } else { lab.next() } {
        if request["method"] == METHOD {
            lookups += 1;
            lab.reply(&request, json!({}));
        } else {
            assert_eq!(request["payload"]["block_id"], "files");
            writes.push(request["payload"]["args"]["data"].as_str().unwrap().to_owned());
            lab.reply(&request, json!({}));
        }
    }
    lab.quiet();
    (writes, lookups)
}

#[::core::prelude::v1::test]
fn clicks_and_small_moves_send_the_same_reports_as_an_older_server() {
    let (press, release) = ("\x1b[<0;7;3M", "\x1b[<0;7;3m");
    let clicks = [press, "\x1b[<32;8;3M", "\x1b[<0;8;3m", press, release, press, release];
    with_lab("clicks_and_small_moves_send_the_same_reports_as_an_older_server", API_REVISION, |lab| {
        let (writes, lookups) = reports(lab, 9);
        assert_eq!(writes[..7], clicks);
        assert_eq!((&writes[7..], lookups > 0), (&[press.to_owned(), release.to_owned()][..], true));
        for (key, value) in [("drag", json!(false)), ("flavor", json!("com.example.program"))] {
            lab.set(0, key, value);
            let (writes, lookups) = reports(lab, 10);
            assert_eq!((&writes[..7], lookups), (&clicks.map(str::to_owned)[..], 0));
            assert!(writes[8].starts_with("\x1b[<32;") && writes[9].ends_with('m'), "{writes:?}");
            lab.set(0, "drag", json!(true));
        }
    });
}

#[::core::prelude::v1::test]
fn stable_revision_31_never_arms_a_native_export() {
    with_peer("stable_revision_31_never_arms_a_native_export", 31, true, |lab| {
        lab.app.set_file_drag_result(lab.window.into(), true);
        let (writes, lookups) = reports(lab, 10);
        assert_eq!((writes.len(), lookups), (10, 0));
        assert!(lab.app.file_drag_offers(lab.window.into()).is_empty());
    });
}

#[::core::prelude::v1::test]
fn an_older_server_gets_the_whole_drag() {
    with_lab("an_older_server_gets_the_whole_drag", MIN_REVISION - 1, |lab| {
        let (writes, lookups) = reports(lab, 10);
        assert_eq!((writes.len(), lookups), (10, 0));
        assert!(writes[8].starts_with("\x1b[<32;"), "{writes:?}");
    });
}

#[::core::prelude::v1::test]
fn output_since_the_last_frame_makes_the_press_an_ordinary_click() {
    with_lab("output_since_the_last_frame_makes_the_press_an_ordinary_click", API_REVISION, |lab| {
        for (change, asked) in [("\x1b[8;1Hlater", true), ("\x1b[3;5Hother.md", false), ("\x1b[1;3HOther notes", false)]
        {
            let at = lab.row(NOTES);
            lab.input([motion(at, None)]);
            lab.stream("files", DataMsg::Chunk { block: "files".into(), bytes: change.into() });
            lab.input([down(at)]);
            assert_eq!(lab.ws(|ws, _| ws.surface.file_drag.is_some()), asked, "{change:?}");
            lab.input([up(at)]);
            lab.wrote("files", "\x1b[<0;7;3M");
            lab.wrote("files", "\x1b[<0;7;3m");
            lab.quiet();
            lab.feed("files", &format!("\x1b[H{}", LISTING.join("\r\n")));
            lab.settle();
        }
    });
}

#[::core::prelude::v1::test]
fn a_new_press_drops_the_row_pressed_before_it() {
    with_lab("a_new_press_drops_the_row_pressed_before_it", API_REVISION, |lab| {
        for (released, late) in [(false, false), (false, true), (true, true)] {
            let first = lab.press(NOTES);
            if released {
                let at = lab.row(NOTES);
                lab.input([up(at)]);
            }
            if !late {
                lab.reply(&first, items(&["notes.md"]));
                lab.settle();
                let ready = |ws: &Workspace| matches!(ws.surface.file_drag.as_ref().unwrap().answer, Answer::Files(_));
                assert!(lab.ws(|ws, _| ready(ws)));
            }
            let at = lab.row(3);
            lab.input([down(at)]);
            lab.wrote("files", "\x1b[<0;7;3m");
            let second = lab.pressed(3);
            if late {
                lab.reply(&first, items(&["notes.md"]));
            }
            let shell = lab.center("shell");
            lab.input([up(shell)]);
            lab.wrote("files", "\x1b[<0;7;4m");
            lab.reply(&second, items(&["it's here.txt"]));
            lab.wrote("shell", r"'/lab/Field notes/it'\''s here.txt' ");
            lab.quiet();
        }
    });
}

#[::core::prelude::v1::test]
fn a_flick_waits_for_rex_only_briefly() {
    with_lab("a_flick_waits_for_rex_only_briefly", API_REVISION, |lab| {
        let lookup = lab.flick();
        lab.app.advance_clock(FILE_DROP_GRACE - Duration::from_millis(1));
        lab.reply(&lookup, items(&["notes.md"]));
        lab.settle();
        lab.wrote("shell", "'/lab/Field notes/notes.md' ");
        lab.quiet();

        let lookup = lab.flick();
        lab.app.advance_clock(FILE_DROP_GRACE);
        assert_eq!(lab.notice().as_deref(), Some(TIMED_OUT));
        lab.reply(&lookup, items(&["notes.md"]));
        lab.quiet();

        // The row can change just before the timer is due.
        lab.flick();
        lab.feed("files", "\x1b[3;5Hother.md");
        lab.app.advance_clock(FILE_DROP_GRACE);
        assert_eq!(lab.notice(), None);
        lab.quiet();
        lab.feed("files", &format!("\x1b[H{}", LISTING.join("\r\n")));
        lab.settle();

        // The answer can overtake a timer that is already due.
        let lookup = lab.flick();
        lab.ws(|ws, _| {
            let Phase::Released { at, .. } = &mut ws.surface.file_drag.as_mut().unwrap().phase else { panic!() };
            *at -= FILE_DROP_GRACE;
        });
        lab.reply(&lookup, items(&["notes.md"]));
        lab.quiet();
        assert_eq!(lab.notice().as_deref(), Some(TIMED_OUT));

        let (shell, right) = (lab.center("shell"), MouseButton::Right);
        let PlatformInput::MouseDown(press) = down(shell) else { unreachable!() };
        let stops: [Step<'_>; 6] = [
            &|lab| {
                lab.commit("é");
                let key = lab.request();
                assert_eq!(key["payload"]["key"]["text"], "é");
                lab.reply(&key, json!({}));
            },
            &|lab| {
                lab.key("up");
                let key = lab.request();
                assert_eq!(key["method"], "client.key");
                lab.reply(&key, json!({}));
            },
            &|lab| lab.key("escape"),
            &|lab| {
                lab.input([PlatformInput::MouseDown(MouseDownEvent { button: right, ..press.clone() })]);
                assert!(lab.ws(|ws, _| ws.surface.menu.is_none()));
            },
            &|lab| {
                let header = lab.ws(|ws, _| ws.painted_bounds("files").unwrap().origin) + point(px(20.), px(8.));
                lab.input([down(header), up(header)]);
            },
            &|lab| {
                for tab in ["w2", "w1"] {
                    lab.view(|view| view["active_window_id"] = json!(tab));
                }
            },
        ];
        for (index, stop) in stops.into_iter().enumerate() {
            let lookup = lab.flick();
            stop(lab);
            lab.reply(&lookup, items(&["notes.md"]));
            lab.quiet();
            assert_eq!(lab.notice(), None, "stop {index}");
        }
    });
}

#[::core::prelude::v1::test]
fn an_answer_for_another_row_ends_the_drag() {
    with_lab("an_answer_for_another_row_ends_the_drag", API_REVISION, |lab| {
        let shell = lab.center("shell");
        for (change, answer) in [
            ("", json!({})),
            ("", items(&["report.csv"])),
            ("\x1b[3;5Hother.md", items(&["notes.md"])),
            ("\x1b[1;3HOther", items(&["notes.md"])),
        ] {
            for (flick, after) in [(false, false), (true, false), (false, true)] {
                let lookup = if flick {
                    lab.flick()
                } else {
                    let lookup = lab.press(NOTES);
                    lab.input([motion(shell, LEFT)]);
                    lab.wrote("files", "\x1b[<0;7;3m");
                    lookup
                };
                if after {
                    lab.reply(&lookup, answer.clone());
                    lab.settle();
                }
                lab.feed("files", change);
                // A late answer can also come before the change is painted.
                if !flick {
                    lab.settle();
                }
                if !after {
                    lab.reply(&lookup, answer.clone());
                    lab.settle();
                }
                lab.input([motion(shell, if flick { None } else { LEFT })]);
                if !flick {
                    lab.input([up(shell)]);
                }
                lab.quiet();
                assert_eq!(lab.notice(), None);
                lab.feed("files", &format!("\x1b[H{}", LISTING.join("\r\n")));
            }
        }
    });
}

#[::core::prelude::v1::test]
fn only_a_local_shell_body_takes_the_path() {
    with_lab("only_a_local_shell_body_takes_the_path", API_REVISION, |lab| {
        let (shell, other) = (lab.ws(|ws, _| ws.painted_bounds("shell").unwrap()), lab.center("other"));
        let header = shell.origin + point(px(20.), px(8.));
        let gap = point(shell.right() + px(1.), shell.center().y);
        for at in [header, gap, other] {
            lab.carry(NOTES, items(&["notes.md"]));
            lab.input([motion(at, LEFT), up(at)]);
            lab.quiet();
        }
        for (key, value, before) in [
            ("host", json!("remote"), Value::Null),
            ("host_id", json!("h2"), json!("h1")),
            ("drop", json!(["directory"]), json!(["file", "directory"])),
            ("flavor", json!("com.superlogical.terminal.onboarding"), json!(session::SHELL_FLAVOR)),
        ] {
            let at = lab.carry(NOTES, items(&["notes.md"]));
            lab.set(1, key, value.clone());
            lab.input([up(at)]);
            lab.quiet();
            lab.set(1, key, before.clone());

            let lookup = lab.flick();
            lab.set(1, key, value);
            lab.reply(&lookup, items(&["notes.md"]));
            lab.quiet();
            lab.set(1, key, before);
        }
        assert_eq!(lab.notice(), None);
        let at = lab.carry(NOTES, items(&["notes.md"; upload::MAX_BATCH_FILES]));
        lab.input([up(at)]);
        lab.wrote("shell", &TYPED.repeat(upload::MAX_BATCH_FILES));
        lab.quiet();
        let too_many = json!({"items": vec![file("notes.md"); upload::MAX_BATCH_FILES + 1]});
        // More than one write can carry.
        let long = format!(
            "calibration-records-arc{}",
            "x".repeat(lab.ws(|ws, _| { paste::budget(ws.installed_control().unwrap(), "fixture", "shell").unwrap() }))
        );
        for (line, answer) in [(NOTES, too_many), (4, items(&["line\nbreak.txt"])), (5, items(&[&long]))] {
            let at = lab.carry(line, answer);
            lab.input([up(at)]);
            lab.quiet();
            assert_eq!(lab.notice().as_deref(), Some(NOT_INSERTED));
        }
    });
}

#[::core::prelude::v1::test]
fn a_held_drag_cancels_and_keeps_keys_from_the_browser() {
    with_lab("a_held_drag_cancels_and_keeps_keys_from_the_browser", API_REVISION, |lab| {
        let PlatformInput::MouseDown(press) = down(point(px(0.), px(0.))) else { unreachable!() };
        let stops: [Step<'_>; 4] = [
            &|lab| lab.key("escape"),
            &|lab| {
                let position = lab.center("shell");
                let button = MouseButton::Right;
                lab.input([PlatformInput::MouseDown(MouseDownEvent { button, position, ..press.clone() })]);
            },
            &|lab| {
                lab.app.update(|cx| {
                    let rt = lab.window.read(cx).unwrap().rt.clone();
                    let other = open_test_workspace(&rt, cx);
                    other.update(cx, |_, window, _| window.activate_window()).unwrap();
                });
                lab.pump();
                lab.app.update(|cx| lab.window.update(cx, |_, window, _| window.activate_window()).unwrap());
            },
            &|lab| {
                lab.ws(|ws, _| ws.installed_control().unwrap().close());
                lab.settle();
            },
        ];
        for stop in stops {
            let shell = lab.carry(NOTES, items(&["notes.md"]));
            lab.key("up");
            lab.key("enter");
            stop(lab);
            lab.settle();
            lab.input([motion(shell, LEFT), up(shell)]);
            lab.quiet();
        }
        assert_eq!(lab.notice(), None);
    });
}

#[::core::prelude::v1::test]
fn a_browser_or_shell_that_changes_ends_the_drag() {
    with_lab("a_browser_or_shell_that_changes_ends_the_drag", API_REVISION, |lab| {
        let closed = |block: &str| DataMsg::Closed { block: block.into(), why: "fixture".into() };
        let changes: [(Step<'_>, Step<'_>, bool); 6] = [
            (&|lab| _ = lab.focus("other"), &|lab| _ = lab.focus("files"), true),
            (&|lab| lab.set(0, "drag", json!(false)), &|lab| lab.set(0, "drag", json!(true)), true),
            (&|lab| lab.set(0, "host_id", json!("h2")), &|lab| lab.set(0, "host_id", json!("h1")), true),
            (&|lab| lab.stream("files", closed("files")), &|lab| lab.reopen("files"), true),
            (&|lab| lab.reopen("files"), &|_| {}, true),
            // A held drag has no shell yet, so it can use one that came back.
            (&|lab| lab.stream("shell", closed("shell")), &|lab| lab.reopen("shell"), false),
        ];
        for (index, (change, restore, held)) in changes.into_iter().enumerate() {
            let shell = lab.carry(NOTES, items(&["notes.md"]));
            change(lab);
            if held {
                assert!(lab.ws(|ws, _| ws.surface.file_drag.is_none()), "change {index}");
                restore(lab);
            }
            lab.input([up(shell)]);
            restore(lab);
            lab.quiet();

            let lookup = lab.flick();
            change(lab);
            restore(lab);
            lab.reply(&lookup, items(&["notes.md"]));
            lab.quiet();
            assert_eq!(lab.notice(), None, "change {index}");
        }
    });
}

#[::core::prelude::v1::test]
fn an_unavailable_pane_ends_the_drag() {
    with_lab("an_unavailable_pane_ends_the_drag", API_REVISION, |lab| {
        lab.view(|_| {});
        for block in ["files", "shell"] {
            let shell = lab.carry(NOTES, items(&["notes.md"]));
            lab.available(block, &[false]);
            lab.input([up(shell)]);
            lab.available(block, &[true]);
            lab.quiet();

            // Coming back before the next frame doesn't revive the drop.
            let lookup = lab.flick();
            lab.available(block, &[false, true]);
            lab.reply(&lookup, items(&["notes.md"]));
            lab.quiet();
            assert_eq!(lab.notice(), None, "{block}");
        }
    });
}

#[::core::prelude::v1::test]
fn a_drop_waits_until_the_browser_has_the_focus() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Focus {
        Early,
        ViewFirst,
        Unpainted,
        ReplyFirst,
        Refused,
        Silent,
    }
    with_lab("a_drop_waits_until_the_browser_has_the_focus", API_REVISION, |lab| {
        for case in [Focus::Early, Focus::ViewFirst, Focus::Unpainted, Focus::ReplyFirst, Focus::Refused, Focus::Silent]
        {
            lab.focus("shell");
            let at = lab.row(NOTES);
            let focus = lab.refocus("files", at);
            let lookup = lab.pressed(NOTES);
            lab.reply(&lookup, items(&["notes.md"]));
            let shell = lab.center("shell");
            lab.input([motion(shell, LEFT)]);
            lab.wrote("files", "\x1b[<0;7;3m");
            if case == Focus::Early {
                let revision = lab.focus("files");
                lab.reply(&focus, json!({"revision": revision}));
                lab.settle();
                lab.input([up(shell)]);
                lab.wrote("shell", TYPED);
                lab.quiet();
                continue;
            }
            lab.input([up(shell)]);
            assert_eq!(lab.next(), None, "{case:?}");
            match case {
                Focus::ViewFirst => {
                    let revision = lab.focus("files");
                    assert_eq!(lab.next(), None, "the view alone doesn't answer the request");
                    lab.reply(&focus, json!({"revision": revision}));
                    lab.wrote("shell", TYPED);
                }
                Focus::Unpainted => {
                    let revision = lab.show(|view| view["windows"][0]["focused_block_id"] = json!("files"));
                    lab.reply(&focus, json!({"revision": revision}));
                    assert_eq!(lab.next(), None, "Rex Ox takes no input for a view it hasn't painted");
                    lab.settle();
                    lab.wrote("shell", TYPED);
                }
                Focus::ReplyFirst => {
                    let revision = lab.ws(|ws, _| ws.snapshot().revision()) + 1;
                    lab.reply(&focus, json!({"revision": revision}));
                    assert_eq!(lab.next(), None, "the browser isn't shown with the focus yet");
                    lab.focus("files");
                    lab.wrote("shell", TYPED);
                }
                Focus::Refused => {
                    lab.answer(&focus, json!({"error": {"code": "refused", "message": "fixture"}}));
                    lab.settle();
                    assert!(lab.ws(|ws, _| ws.surface.file_drag.is_none()));
                    let notice = lab.ws(|ws, _| ws.toast.take().map(|toast| toast.text.to_string()));
                    assert!(notice.is_none_or(|notice| ![TIMED_OUT, NOT_INSERTED].contains(&&*notice)));
                    lab.focus("files");
                }
                _ => {
                    lab.app.advance_clock(FILE_DROP_GRACE);
                    assert_eq!(lab.notice().as_deref(), Some(TIMED_OUT));
                    let revision = lab.focus("files");
                    lab.reply(&focus, json!({"revision": revision}));
                }
            }
            lab.quiet();
            assert_eq!(lab.notice(), None, "{case:?}");
        }
    });
}

#[::core::prelude::v1::test]
fn keys_and_drops_after_a_drop_follow_its_path() {
    with_lab("keys_and_drops_after_a_drop_follow_its_path", API_REVISION, |lab| {
        for failed in [false, true] {
            let path = lab.drop_on("shell");
            let at = lab.center("shell");
            lab.input([motion(at, None), down(at), up(at)]);
            lab.key("enter");
            assert_eq!(lab.next(), None, "Enter must not overtake the path");
            if failed {
                lab.answer(&path, json!({"error": {"code": "internal", "message": "fixture"}}));
            } else {
                lab.reply(&path, json!({}));
            }
            let focus = lab.request();
            assert_eq!(focus["payload"]["block_id"], "shell", "{focus}");
            let revision = lab.focus("shell");
            lab.reply(&focus, json!({"revision": revision}));
            if failed {
                assert_eq!(lab.next(), None, "what waited behind a failed write is dropped");
                assert_eq!(lab.reports.len(), 1, "{:?}", lab.reports);
            } else {
                let enter = lab.request();
                assert_eq!(enter["payload"]["key"]["key"], "enter", "{enter}");
                lab.reply(&enter, json!({}));
                assert!(lab.reports.is_empty(), "{:?}", lab.reports);
            }
            lab.focus("files");
            lab.quiet();
        }
        // Each drop is a paste of its own, whichever shell it is for.
        for block in ["shell", "second"] {
            let path = lab.drop_on("shell");
            let (from, to) = (lab.row(3), lab.center(block));
            lab.input([motion(from, None), down(from)]);
            assert_eq!(lab.next(), None, "the next drag starts behind the paste");
            lab.reply(&path, json!({}));
            let lookup = lab.pressed(3);
            lab.input([up(to)]);
            lab.wrote("files", "\x1b[<0;7;4m");
            lab.reply(&lookup, items(&["it's here.txt"]));
            lab.wrote(block, r"'/lab/Field notes/it'\''s here.txt' ");
            lab.quiet();
        }
    });
}
