//! Drops that the pane's terminal copies, or that fall back to the upload.

use std::{ffi::OsStr, os::unix::ffi::OsStrExt, time::Duration};

use futures::{SinkExt, StreamExt};
use gpui_kit::TestApp;
use rex_core::control::API_REVISION;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{
    Message,
    handshake::server::{ErrorResponse, Request, Response},
    protocol::{CloseFrame, frame::coding::CloseCode},
};

use super::{
    tests::{Fixture, next_view, with_fixture_at},
    *,
};
use crate::workspace::tests::TestPeer;

const UPLOAD: &str = "com.superlogical.terminal.upload_begin";
const DROP: &str = "com.superlogical.terminal.drop";

impl Fixture {
    /// Changes the row of the pane that takes the drops.
    pub(in crate::workspace) fn row(&self, app: &mut TestApp, fields: Value) {
        app.update(|cx| {
            self.window
                .update(cx, |ws, _, _| {
                    let mut view = next_view(ws);
                    let row = view["windows"][0]["layers"][0]["blocks"][1].as_object_mut().unwrap();
                    row.extend(fields.as_object().unwrap().clone());
                    ws.on_view(view);
                })
                .unwrap();
        });
        app.run_until_parked();
    }

    /// A file or, for a name that ends in a slash, a folder beside the fixture's own file.
    pub(in crate::workspace) fn make(&self, name: &str) -> PathBuf {
        let path = self.file.with_file_name(name.trim_end_matches('/'));
        if name.ends_with('/') {
            std::fs::create_dir_all(&path).unwrap();
        } else {
            std::fs::write(&path, b"fixture").unwrap();
        }
        path
    }

    #[track_caller]
    pub(in crate::workspace) fn ask(&mut self, app: &mut TestApp, method: &str) -> Value {
        let request = self.request(app);
        assert_eq!(request["method"], method, "{request}");
        request
    }

    #[track_caller]
    pub(in crate::workspace) fn ask_drop(&mut self, app: &mut TestApp) -> Value {
        self.ask(app, DROP)
    }

    pub(in crate::workspace) fn refuse(&mut self, request: &Value) {
        self.reply(request, json!({"error": {"code": "refused", "message": "fixture reason"}}));
    }

    /// Asks for each item, and returns their streams in order.
    pub(in crate::workspace) fn accept_items(&mut self, app: &mut TestApp, request: &Value) -> Vec<TestPeer> {
        let count = request["payload"]["args"]["items"].as_array().unwrap().len();
        let send: Vec<_> = (0..count).map(|i| json!({"item": i, "ref": i.to_string()})).collect();
        self.reply(request, json!({"payload": {"send": send}}));
        (0..count)
            .map(|item| {
                let connect = self.ask(app, "data.connect");
                assert_eq!(connect["payload"]["data_ref_id"], item.to_string());
                self.reply(&connect, json!({"payload": {"ticket": "BwcHBwcHBwcHBwcHBwcHBw"}}));
                self.accept_stream()
            })
            .collect()
    }

    fn accept_stream(&self) -> TestPeer {
        #[allow(clippy::result_large_err)]
        let handshake = |req: &Request, mut resp: Response| -> Result<Response, ErrorResponse> {
            let protocol = req.headers()["Sec-WebSocket-Protocol"].clone();
            assert_eq!(protocol, "rex.data.bytes.v1");
            resp.headers_mut().insert("Sec-WebSocket-Protocol", protocol);
            Ok(resp)
        };
        self.rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let (stream, _) = self.listener.accept().await.unwrap();
                let mut data = tokio_tungstenite::accept_hdr_async(stream, handshake).await.unwrap();
                data.next().await.unwrap().unwrap();
                let mut welcome = vec![0x81];
                welcome.extend([9; 16]);
                welcome.extend([0; 7]);
                welcome.extend(1u64.to_le_bytes());
                data.send(Message::binary(welcome)).await.unwrap();
                data
            })
            .await
            .expect("no data stream was opened")
        })
    }

    /// Reads an item up to its end message. False if its stream stops first.
    pub(in crate::workspace) fn receive(&self, stream: &mut TestPeer) -> bool {
        self.rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    match stream.next().await {
                        Some(Ok(Message::Binary(bytes))) if bytes.is_empty() => return true,
                        Some(Ok(Message::Binary(_))) => {}
                        _ => return false,
                    }
                }
            })
            .await
            .expect("the item stalled")
        })
    }

    pub(in crate::workspace) fn close_stream(&self, stream: &mut TestPeer, code: u16) {
        let frame = CloseFrame { code: CloseCode::from(code), reason: "".into() };
        self.rt.block_on(stream.send(Message::Close(Some(frame)))).unwrap();
    }

    pub(in crate::workspace) fn card(&self, app: &mut TestApp) -> Option<(String, String)> {
        app.run_until_parked();
        app.update(|cx| self.window.update(cx, |ws, _, cx| ws.test_transfer_card(cx)).unwrap())
    }

    pub(in crate::workspace) fn toast(&self, app: &mut TestApp) -> Option<String> {
        app.update(|cx| self.window.update(cx, |ws, _, _| ws.toast.take().map(|toast| toast.text.to_string())).unwrap())
    }

    #[track_caller]
    fn uploads(&mut self, app: &mut TestApp, name: &str) {
        let request = self.ask(app, UPLOAD);
        assert_eq!(
            (&request["payload"]["block_id"], &request["payload"]["args"]["name"]),
            (&json!("b2"), &json!(name))
        );
        self.refuse(&request);
        self.wait(app, |ws| ws.toast.is_some());
        assert_eq!(self.toast(app).as_deref(), Some("Rex refused Insert File. No paths were inserted."));
    }
}

/// A pane on Rex's own terminal that takes files and folders.
pub(in crate::workspace) fn terminal_row() -> Value {
    json!({"creator_name": "com.superlogical.terminal", "drop": ["file", "directory"]})
}

fn with_remote(name: &str, revision: u64, test: impl FnOnce(&mut Fixture, &mut TestApp)) {
    with_fixture_at(
        module_path!(),
        name,
        revision,
        |ctl| ctl,
        |fixture, app| {
            fixture.row(app, terminal_row());
            test(fixture, app);
        },
    );
}

#[::core::prelude::v1::test]
fn every_selection_has_one_route() {
    let dir = tempfile::tempdir().unwrap();
    let (folder, odd) = (dir.path().join("folder"), dir.path().join(OsStr::from_bytes(b"caf\xe9.txt")));
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(&odd, b"fixture").unwrap();
    let files = |count: usize| -> Vec<PathBuf> {
        (0..count)
            .map(|i| {
                let path = dir.path().join(format!("item{i}.txt"));
                std::fs::write(&path, b"fixture").unwrap();
                path
            })
            .collect()
    };
    let with = |mut paths: Vec<PathBuf>, more: &PathBuf| {
        paths.push(more.clone());
        paths
    };
    let marked = |count: usize, mark: char| with(files(count), &dir.path().join(format!("a{mark}b.txt")));
    for mark in ['\u{202e}', '\n'] {
        std::fs::write(dir.path().join(format!("a{mark}b.txt")), b"fixture").unwrap();
    }
    let long = dir.path().join("n".repeat(251));
    std::fs::write(&long, b"fixture").unwrap();
    let route = |paths: Vec<PathBuf>, files: bool, folders: bool| match inspect_drop(paths, Takes { files, folders }) {
        Ok(DropSelection::Items(_, true)) => "drop or upload",
        Ok(DropSelection::Items(_, false)) => "drop",
        Ok(DropSelection::TooManyItems) => "over 256",
        Ok(DropSelection::Files(_)) => "upload",
        Ok(DropSelection::WithFolder(_)) => "folder question",
        Ok(DropSelection::TooMany) => "over 16",
        Err(_) => "unreadable",
    };
    // With both kinds taken, files only, folders only and neither.
    for (what, paths, routes) in [
        ("1 file", files(1), ["drop or upload", "drop or upload", "upload", "upload"]),
        ("16 files", files(16), ["drop or upload", "drop or upload", "upload", "upload"]),
        ("17 files", files(17), ["drop", "drop", "over 16", "over 16"]),
        ("256 files", files(256), ["drop", "drop", "over 16", "over 16"]),
        ("257 files", files(257), ["over 256", "over 256", "over 16", "over 16"]),
        ("a folder", vec![folder.clone()], ["drop", "folder question", "drop", "folder question"]),
        ("a mix", with(files(1), &folder), ["drop", "folder question", "folder question", "folder question"]),
        ("a reversing mark", marked(0, '\u{202e}'), ["upload"; 4]),
        ("15 files and a line break", marked(15, '\n'), ["upload"; 4]),
        ("a name that isn't UTF-8", vec![odd], ["upload"; 4]),
        ("a long name", vec![long], ["upload"; 4]),
        ("16 files and a line break", marked(16, '\n'), ["drop", "drop", "over 16", "over 16"]),
    ] {
        let takes = [(true, true), (true, false), (false, true), (false, false)];
        assert_eq!(takes.map(|(files, folders)| route(paths.clone(), files, folders)), routes, "{what}");
    }
}

fn a_file_goes_by(name: &str, revision: u64, method: &str) {
    with_remote(name, revision, |fixture, app| {
        fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
        let request = fixture.ask(app, method);
        fixture.refuse(&request);
    });
}

#[::core::prelude::v1::test]
fn a_file_is_uploaded_at_r20() {
    a_file_goes_by("a_file_is_uploaded_at_r20", 20, UPLOAD);
}

#[::core::prelude::v1::test]
fn a_file_is_uploaded_at_r31() {
    a_file_goes_by("a_file_is_uploaded_at_r31", 31, UPLOAD);
}

#[::core::prelude::v1::test]
fn a_file_is_uploaded_at_r50() {
    a_file_goes_by("a_file_is_uploaded_at_r50", 50, UPLOAD);
}

#[::core::prelude::v1::test]
fn a_file_is_dropped_at_r51() {
    a_file_goes_by("a_file_is_dropped_at_r51", 51, DROP);
}

#[::core::prelude::v1::test]
fn a_pane_gets_only_the_kinds_it_takes() {
    with_remote("a_pane_gets_only_the_kinds_it_takes", API_REVISION, |fixture, app| {
        let folder = fixture.make("sample folder/");
        for row in [
            json!({"drop": ["directory"]}),
            json!({"drop": []}),
            json!({"drop": null}),
            json!({"drop": ["file"], "creator_name": "com.example.browser"}),
        ] {
            fixture.row(app, row);
            fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
            fixture.uploads(app, "selection.txt");
        }
        fixture.row(app, json!({"drop": ["file"], "creator_name": "com.superlogical.terminal"}));
        fixture.drop_paths(app, &[folder]);
        // The question about the pane's folder starts by asking what the server offers.
        let request = fixture.ask(app, "block_creator.list");
        fixture.reply(&request, json!({"payload": {"creators": []}}));
    });
}

#[::core::prelude::v1::test]
fn a_drop_names_the_pane_and_never_the_local_folder() {
    with_remote("a_drop_names_the_pane_and_never_the_local_folder", API_REVISION, |fixture, app| {
        let folder = fixture.make("sample folder/");
        // The same on This Computer, when the server can't be shown to see these files.
        for local in [false, true] {
            app.update(|cx| {
                let look = |ws: &mut Workspace, _: &mut Window, _: &mut Context<Workspace>| {
                    if local {
                        ws.local_server = ws.endpoint().to_owned();
                    }
                };
                fixture.window.update(cx, look).unwrap()
            });
            fixture.drop_paths(app, &[folder.clone(), fixture.file.clone()]);
            let request = fixture.ask_drop(app);
            assert_eq!(
                request["payload"],
                json!({"session_id": "fixture", "block_id": "b2", "args": {"items": [
                    {"kind": "directory", "name": "sample folder"},
                    {"kind": "file", "name": "selection.txt", "size": 16},
                ]}})
            );
            fixture.refuse(&request);
            fixture.wait(app, |ws| !ws.test_transfer_running());
            assert_eq!(fixture.toast(app), None);
        }
    });
}

#[::core::prelude::v1::test]
fn a_few_files_are_uploaded_when_rex_refuses_the_drop() {
    with_remote("a_few_files_are_uploaded_when_rex_refuses_the_drop", API_REVISION, |fixture, app| {
        fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
        let request = fixture.ask_drop(app);
        app.advance_clock(Duration::from_secs(5));
        assert_eq!(fixture.card(app), None, "a drop that can still become an upload shows no card");
        fixture.refuse(&request);
        fixture.uploads(app, "selection.txt");
        assert_eq!(fixture.card(app), None);
        assert!(app.update(|cx| !fixture.window.read(cx).unwrap().test_transfer_running()));
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_refused_drop_that_cannot_be_uploaded_shows_why() {
    with_remote("a_refused_drop_that_cannot_be_uploaded_shows_why", API_REVISION, |fixture, app| {
        let folder = fixture.make("sample folder/");
        let many: Vec<_> = (0..17).map(|i| fixture.make(&format!("item{i}.txt"))).collect();
        let large = fixture.make("large.bin");
        std::fs::File::create(&large).unwrap().set_len(upload::MAX_FILE + 1).unwrap();
        for paths in [vec![folder.clone()], vec![folder, fixture.file.clone()], many, vec![large]] {
            fixture.drop_paths(app, &paths);
            let request = fixture.ask_drop(app);
            fixture.refuse(&request);
            fixture.wait(app, |ws| !ws.test_transfer_running());
            let shown = Some(("Rex refused the drop".to_owned(), "Fixture reason.".to_owned()));
            assert_eq!(fixture.card(app), shown, "{} items", paths.len());
            fixture.assert_quiet();
        }
    });
}

#[::core::prelude::v1::test]
fn an_answer_that_is_not_a_refusal_never_starts_an_upload() {
    with_fixture_at(
        module_path!(),
        "an_answer_that_is_not_a_refusal_never_starts_an_upload",
        API_REVISION,
        control::Control::with_short_reply_deadline,
        |fixture, app| {
            fixture.row(app, terminal_row());
            for reply in [Some(json!({"payload": {}})), None] {
                fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
                let request = fixture.ask_drop(app);
                if let Some(reply) = reply {
                    fixture.reply(&request, reply);
                }
                fixture.wait(app, |ws| !ws.test_transfer_running());
                let (title, detail) = fixture.card(app).unwrap();
                assert_eq!((&*title, &*detail), ("Drop failed", "Rex didn't answer as expected. Nothing was typed."));
                fixture.assert_quiet();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn a_refused_drop_is_not_uploaded_to_a_pane_that_changed() {
    with_remote("a_refused_drop_is_not_uploaded_to_a_pane_that_changed", API_REVISION, |fixture, app| {
        fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
        let request = fixture.ask_drop(app);
        app.update(|cx| {
            let leave = |ws: &mut Workspace, _: &mut Window, _: &mut Context<Workspace>| {
                let mut view = next_view(ws);
                view["windows"].as_array_mut().unwrap().push(json!({"window_id": "other", "layers": []}));
                view["active_window_id"] = json!("other");
                ws.on_view(view);
            };
            fixture.window.update(cx, leave).unwrap()
        });
        fixture.refuse(&request);
        fixture.wait(app, |ws| ws.toast.is_some());
        assert_eq!(fixture.toast(app).as_deref(), Some(DROP_STOPPED));
        assert_eq!(fixture.card(app), None);
        fixture.assert_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_few_files_are_uploaded_while_another_transfer_runs() {
    with_remote("a_few_files_are_uploaded_while_another_transfer_runs", API_REVISION, |fixture, app| {
        let folder = fixture.make("sample folder/");
        let many: Vec<_> = (0..17).map(|i| fixture.make(&format!("item{i}.txt"))).collect();
        fixture.drop_paths(app, std::slice::from_ref(&folder));
        let running = fixture.ask_drop(app);
        fixture.drop_paths(app, std::slice::from_ref(&fixture.file));
        fixture.uploads(app, "selection.txt");
        for paths in [vec![folder], many] {
            fixture.drop_paths(app, &paths);
            fixture.wait(app, |ws| ws.toast.is_some());
            assert_eq!(fixture.toast(app).as_deref(), Some("A transfer is already running in this window"));
            fixture.assert_quiet();
        }
        assert!(app.update(|cx| fixture.window.read(cx).unwrap().test_transfer_running()));
        fixture.refuse(&running);
    });
}

#[::core::prelude::v1::test]
fn a_drop_of_257_items_sends_nothing() {
    with_remote("a_drop_of_257_items_sends_nothing", API_REVISION, |fixture, app| {
        let paths = vec![fixture.file.clone(); 257];
        fixture.drop_paths(app, &paths);
        fixture.wait(app, |ws| ws.toast.is_some());
        assert_eq!(fixture.toast(app).as_deref(), Some("Drop up to 256 files and folders at a time."));
        fixture.assert_quiet();
    });
}
