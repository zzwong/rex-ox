use futures::{SinkExt, StreamExt};
use ghostty_vt::{Terminal, terminal::Options};
use gpui_kit::TestApp;
use rex_core::{
    control::{API_REVISION, Control},
    pane::Pane,
};
use tokio::{net::TcpListener, runtime::Runtime, sync::mpsc};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::workspace::tests::{
    TestPeer, accept_test_peer_with_revision,
    drag_resize::{down, input, motion, up},
    install_test_mirror, install_test_terminal_control, open_test_workspace,
    script_question_keys::dispatch_key,
    show_test_snapshot, with_test_clipboard_workspace,
};

const LISTING: [&str; 7] = [
    "~/Field notes                                 1/6",
    "❯ \u{f07b} fixtures/                    -  Dec 22 01:17 ┃",
    "  \u{f016} notes.md                    10  Dec 22 01:17 ┃",
    "  \u{f016} it's here.txt                0  Dec 22 01:17 ┃",
    "  \u{f016} line\u{fffd}break.txt              10  Dec 22 01:17 ┃",
    "  \u{f016} calibration-records-arch…    10  Dec 22 01:17 │",
    "  \u{f016} 写真.png                     10  Dec 22 01:17 │",
];
const NOTES: u16 = 2;
const LEFT: Option<MouseButton> = Some(MouseButton::Left);

fn file(name: &str) -> Value {
    json!({"kind": "file", "name": name, "path": format!("/lab/Field notes/{name}"), "ref": "r", "size": 1})
}

fn items(names: &[&str]) -> Value {
    json!({"items": names.iter().map(|name| file(name)).collect::<Vec<_>>()})
}

struct Lab<'a> {
    window: WindowHandle<Workspace>,
    app: &'a mut TestApp,
    rt: Runtime,
    peer: TestPeer,
    msgs: mpsc::UnboundedReceiver<Msg>,
}

fn with_lab(name: &str, revision: u64, test: impl FnOnce(&mut Lab<'_>)) {
    with_test_clipboard_workspace(module_path!(), name, |window, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, events, peer) = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let (ctl, peer) =
                tokio::join!(Control::connect(&endpoint), accept_test_peer_with_revision(&listener, false, revision));
            let (ctl, events) = ctl.unwrap();
            (ctl, events, peer)
        });
        let (tx, msgs) = mpsc::unbounded_channel();
        app.update(|cx| {
            window
                .update(cx, |ws, window, cx| {
                    let reports = tx.clone();
                    install_test_terminal_control(ws, ctl, rt.handle().clone(), move |report| {
                        let _ = reports.send(Msg::Status(report));
                    });
                    ws.msg_tx = tx;
                    ws.settings.focus_follows_mouse = true;
                    ws.settings.smooth_terminal_resizing = false;
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                    ws.settings.pane_headers = crate::settings::HeaderMode::Always;
                    let shell = json!({"flavor": session::SHELL_FLAVOR, "ui": ["terminal"], "host_id": "h1",
                        "owner": "fixture", "drop": ["file", "directory"]});
                    let block = |id: &str, flavor: &str| {
                        let mut block = shell.clone();
                        block["block_id"] = json!(id);
                        block["flavor"] = json!(flavor);
                        block["drag"] = json!(flavor == BROWSER);
                        block
                    };
                    let split = |before: Value, after: Value| {
                        json!({"split": {"direction": "horizontal", "ratio": 0.5, "before": before, "after": after}})
                    };
                    let mut view = json!({"session_id": "fixture", "revision": 1,
                        "active_window_id": "w1", "windows": [{"window_id": "w1", "focused_block_id": "files", "layers": [{
                            "layer_id": "base", "kind": "tiled",
                            "blocks": [block("files", BROWSER), block("shell", session::SHELL_FLAVOR),
                                block("other", BROWSER)],
                            "layout": split(json!({"block_id": "files"}),
                                split(json!({"block_id": "shell"}), json!({"block_id": "other"}))),
                        }]}]});
                    rex_core::block_view::stamp_rows(&mut view, revision);
                    show_test_snapshot(ws, view);
                    for block in ["files", "shell", "other"] {
                        let mut terminal =
                            Terminal::new(Options { cols: 60, rows: 12, max_scrollback: 0 }).unwrap();
                        if block != "shell" {
                            terminal.vt_write(LISTING.join("\r\n").as_bytes());
                            terminal.vt_write(b"\x1b[?1002h\x1b[?1006h");
                        }
                        install_test_mirror(ws, block, Pane::for_terminal(terminal).unwrap());
                        ws.terminals.install_test_follower(block);
                    }
                    ws.fetch_pane_drop_methods();
                    ws.surface.focus.focus(window, cx);
                })
                .unwrap();
        });
        let mut lab = Lab { window, app, rt, peer, msgs };
        let help = lab.request();
        assert_eq!(help["method"], "help.all");
        lab.reply(
            &help,
            json!({"methods": [], "block_types": [{"methods": [{"name": "drag", "invoke": {"method": METHOD}}]}]}),
        );
        let status = lab.request();
        assert_eq!(status["method"], "server.status");
        lab.reply(&status, json!({"host_id": "h1"}));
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
            self.ws(|ws, cx| ws.on_msg(msg, cx));
        }
    }

    fn settle(&mut self) {
        for _ in 0..5 {
            self.pump();
            self.rt.block_on(async { tokio::time::sleep(Duration::from_millis(10)).await });
        }
        self.pump();
        self.app.update(|cx| {
            cx.update_window(self.window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        });
    }

    fn next(&mut self) -> Option<Value> {
        loop {
            self.pump();
            let wait = Duration::from_millis(60);
            let frame = self.rt.block_on(async { tokio::time::timeout(wait, self.peer.next()).await });
            let request: Value = serde_json::from_str(&frame.ok()??.ok()?.into_text().ok()?).ok()?;
            if request["payload"]["method"] != "resize" {
                return Some(request);
            }
            self.reply(&request, json!({}));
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
            assert!(ws.surface.file_drag.drag.is_none());
            assert_eq!(ws.surface.file_drag.pasting, None);
            assert!(!matches!(ws.surface.drag, Some(Drag::File)));
            assert_eq!(ws.chosen_pane(), Some("files"));
        });
    }

    fn answer(&mut self, request: &Value, result: Value) {
        let mut reply = json!({"type": "response", "id": request["id"], "seq": 0});
        reply.as_object_mut().unwrap().extend(result.as_object().unwrap().clone());
        self.rt.block_on(self.peer.send(Message::text(reply.to_string()))).unwrap();
    }

    fn reply(&mut self, request: &Value, payload: Value) {
        self.answer(request, json!({"payload": payload}));
    }

    fn input(&mut self, events: impl IntoIterator<Item = PlatformInput>) {
        self.app.update(|cx| input(self.window, cx, events));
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
        let press = self.write("files", &format!("\x1b[<0;7;{}M", line + 1));
        assert_eq!(self.next(), None, "the lookup must wait for the press");
        self.reply(&press, json!({}));
        // The browser marks the pressed row and renumbers its counter.
        self.feed("files", &format!("\x1b[2;1H \x1b[{};1H❯\x1b[1;47H{line}", line + 1));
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
        let lookup = self.press(line);
        let (near, shell) = (self.row(line) + point(px(3.), px(0.)), self.center("shell"));
        self.input([motion(near, LEFT)]);
        assert!(!self.ws(|ws, _| matches!(ws.surface.drag, Some(Drag::File))), "below the threshold");
        self.input([motion(shell, LEFT)]);
        self.wrote("files", &format!("\x1b[<0;7;{}m", line + 1));
        self.reply(&lookup, answer);
        self.settle();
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
        assert!(self.ws(|ws, _| matches!(ws.surface.file_drag.drag.as_ref().unwrap().phase, Phase::Released { .. })));
        lookup
    }

    fn notice(&mut self) -> Option<String> {
        self.settle();
        self.ws(|ws, _| ws.toast.take().map(|toast| toast.text.to_string()))
    }

    fn set(&mut self, block: usize, key: &str, value: Value) {
        self.ws(|ws, _| {
            let mut view = ws.snapshot().raw().clone();
            view["revision"] = json!(view["revision"].as_u64().unwrap() + 1);
            view["windows"][0]["layers"][0]["blocks"][block][key] = value;
            show_test_snapshot(ws, view);
        });
        self.settle();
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

#[::core::prelude::v1::test]
fn the_answer_must_name_the_row_as_the_browser_draws_it() {
    let rows = |line: usize| BrowserRows::new(LISTING[line], LISTING[0]).unwrap();
    for (line, name, folder, drawn) in [
        (1, "fixtures", true, true),
        (1, "fixtures", false, false),
        (2, "notes.md", false, true),
        (2, "notes", false, false),
        (2, "report.csv", false, false),
        (4, "line\nbreak.txt", false, true),
        (4, "line break.txt", false, false),
        (5, "calibration-records-archive-2026.csv", false, true),
        (5, "calibration-records-arch", false, false),
        (5, "calibration-notes.csv", false, false),
        (6, "写真.png", false, true),
    ] {
        assert_eq!(rows(line).draws(name, folder), drawn, "{name:?}");
    }
    let moved = BrowserRows::new(&LISTING[2].replacen(' ', "❯", 1), &LISTING[0].replace("1/6", "2/6"));
    assert_eq!(moved.unwrap(), rows(2));
    for first in
        ["~/Field notes                                 1/7", "~/Other notes                                 1/6"]
    {
        assert_ne!(BrowserRows::new(LISTING[2], first).unwrap(), rows(2));
    }
    assert_eq!(BrowserRows::new(LISTING[0], LISTING[0]), None);
    assert_eq!(cut_middle("calibration-records.csv", |name| name.chars().count() <= 14), "calibr…rds.csv");
}

#[::core::prelude::v1::test]
fn a_drag_types_the_quoted_path_into_the_shell_and_keeps_focus() {
    with_lab("a_drag_types_the_quoted_path_into_the_shell_and_keeps_focus", API_REVISION, |lab| {
        let long = "calibration-records-archive-2026.csv";
        for (line, name, typed) in [
            (NOTES, "notes.md", "'/lab/Field notes/notes.md' ".to_owned()),
            (3, "it's here.txt", r"'/lab/Field notes/it'\''s here.txt' ".to_owned()),
            (5, long, format!("'/lab/Field notes/{long}' ")),
        ] {
            let shell = lab.carry(line, items(&[name]));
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
        let folder = json!({"items": [{"kind": "directory", "name": "fixtures", "path": "/lab/fixtures"}]});
        let shell = lab.carry(1, folder);
        lab.input([up(shell)]);
        lab.wrote("shell", "\x1b[200~/lab/fixtures \x1b[201~");
        lab.quiet();
        let shell = lab.carry(NOTES, items(&["report.csv", "notes.md"]));
        lab.input([up(shell)]);
        lab.wrote("shell", "\x1b[200~'/lab/Field notes/report.csv' '/lab/Field notes/notes.md' \x1b[201~");
        lab.quiet();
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

/// The reports a click, a double-click and a drag write, with the lookups left out.
fn reports(lab: &mut Lab<'_>, drag: bool) -> (Vec<String>, usize) {
    let (at, shell) = (lab.row(NOTES), lab.center("shell"));
    let near = at + point(px(3.), px(0.));
    let press = |count| {
        let PlatformInput::MouseDown(ev) = down(at) else { unreachable!() };
        PlatformInput::MouseDown(MouseDownEvent { click_count: count, ..ev })
    };
    lab.input([press(1), motion(near, LEFT), up(near), press(1), up(at), press(2), up(at)]);
    if drag {
        lab.input([press(1), motion(shell, LEFT), up(shell)]);
    }
    let (mut writes, mut lookups) = (Vec::new(), 0);
    while let Some(request) = lab.next() {
        if request["method"] == METHOD {
            lookups += 1;
            lab.reply(&request, items(&["notes.md"]));
        } else {
            assert_eq!(request["payload"]["block_id"], "files");
            writes.push(request["payload"]["args"]["data"].as_str().unwrap().to_owned());
            lab.reply(&request, json!({}));
        }
    }
    (writes, lookups)
}

#[::core::prelude::v1::test]
fn clicks_send_the_same_reports_as_an_older_server() {
    let (press, release) = ("\x1b[<0;7;3M", "\x1b[<0;7;3m");
    with_lab("clicks_send_the_same_reports_as_an_older_server", API_REVISION, |lab| {
        let clicks = [press, release].repeat(3);
        assert_eq!(reports(lab, false).0, clicks);
        lab.quiet();
        lab.set(0, "drag", json!(false));
        let (writes, lookups) = reports(lab, true);
        assert_eq!(writes[..6], clicks);
        assert_eq!((writes[6].as_str(), lookups), (press, 0));
        assert!(writes[7].starts_with("\x1b[<32;") && writes[8].ends_with('m'), "{writes:?}");
        lab.quiet();
    });
}

#[::core::prelude::v1::test]
fn an_older_server_gets_the_whole_drag() {
    with_lab("an_older_server_gets_the_whole_drag", MIN_REVISION - 1, |lab| {
        let (writes, lookups) = reports(lab, true);
        assert_eq!((writes.len(), lookups), (9, 0));
        assert!(writes[7].starts_with("\x1b[<32;"), "{writes:?}");
        lab.quiet();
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

        let (shell, right) = (lab.center("shell"), MouseButton::Right);
        let PlatformInput::MouseDown(press) = down(shell) else { unreachable!() };
        let stops: [&dyn Fn(&mut Lab<'_>); 5] = [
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
            &|lab| lab.ws(|ws, _| ws.navigation += 1),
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
            ("\x1b[1;1H~/Other notes", items(&["notes.md"])),
        ] {
            for flick in [false, true] {
                let lookup = if flick {
                    lab.flick()
                } else {
                    let lookup = lab.press(NOTES);
                    lab.input([motion(shell, LEFT)]);
                    lab.wrote("files", "\x1b[<0;7;3m");
                    lookup
                };
                lab.feed("files", change);
                lab.reply(&lookup, answer.clone());
                lab.settle();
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
            lab.set(1, key, value);
            let at = lab.carry(NOTES, items(&["notes.md"]));
            lab.input([up(at)]);
            lab.quiet();
            lab.set(1, key, before);
        }
        assert_eq!(lab.notice(), None);
        let too_many = json!({"items": vec![file("notes.md"); upload::MAX_BATCH_FILES + 1]});
        let relative = json!({"items": [{"kind": "file", "name": "notes.md", "path": "notes.md"}]});
        for (line, answer) in [(NOTES, too_many), (NOTES, relative), (4, items(&["line\nbreak.txt"]))] {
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
        let stops: [&dyn Fn(&mut Lab<'_>); 4] = [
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
fn an_unconfirmed_paste_is_reported_once_and_not_sent_again() {
    with_lab("an_unconfirmed_paste_is_reported_once_and_not_sent_again", API_REVISION, |lab| {
        let shell = lab.carry(NOTES, items(&["notes.md"]));
        lab.input([up(shell)]);
        let paste = lab.write("shell", "'/lab/Field notes/notes.md' ");
        let again = lab.carry(NOTES, items(&["notes.md"]));
        lab.input([up(again)]);
        assert_eq!(lab.notice().as_deref(), Some(IN_PROGRESS));
        lab.answer(&paste, json!({"error": {"code": "refused", "message": "fixture"}}));
        assert_eq!(lab.notice().as_deref(), Some(NOT_INSERTED));
        lab.quiet();

        let shell = lab.carry(NOTES, items(&["notes.md"]));
        lab.input([up(shell)]);
        lab.write("shell", "'/lab/Field notes/notes.md' ");
        lab.rt.block_on(lab.peer.close(None)).unwrap();
        assert_eq!(lab.notice().as_deref(), Some(UNCONFIRMED));
        lab.settle();
        assert_eq!(lab.notice(), None);
    });
}
