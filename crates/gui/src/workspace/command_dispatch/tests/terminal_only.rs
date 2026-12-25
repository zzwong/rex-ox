use std::time::Duration;

use rex_core::pane::Pane;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::{Command, show_test_snapshot, with_test_workspace};
use crate::{
    contextmenu::Entry,
    workspace::{
        Workspace,
        creation_tests::request,
        tests::{install_test_mirror, install_test_terminal_peer},
    },
};

/// Every pane here has the interface that this client draws as a terminal.
fn view(revision: u64, creator: &str, flavor: &str) -> Value {
    let mut view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w1", "windows":[{
        "window_id":"w1", "focused_block_id":"b1", "layers":[{"kind":"tiled", "layout":{"block_id":"b1"},
            "blocks":[{"block_id":"b1", "creator_name":creator, "flavor":flavor, "ui":["terminal"]}]}],
    }]});
    rex_core::block_view::stamp_rows(&mut view, revision);
    view
}

fn enabled(ws: &Workspace, title: &str) -> bool {
    ws.terminal_menu("b1")
        .into_iter()
        .find_map(|entry| match entry {
            Entry::Item(item) if item.label.as_ref() == title => Some(item.enabled),
            _ => None,
        })
        .unwrap()
}

#[test]
fn only_a_terminal_pane_is_cleared_or_reset() {
    let name = "only_a_terminal_pane_is_cleared_or_reset";
    with_test_workspace(module_path!(), name, |handle, cx| {
        for (creator, flavor, terminal) in [
            ("com.superlogical.terminal", "com.superlogical.terminal.shell", true),
            ("com.superlogical.fs", "com.superlogical.fs.browser", false),
            ("com.superlogical.viewer", "com.superlogical.viewer.file", false),
            ("org.example.lab", "org.example.lab.counter", false),
        ] {
            for revision in [47, 69, 73] {
                let case = format!("{flavor} at r{revision}");
                let (rt, mut peer) = handle
                    .update(cx, |ws, _, cx| {
                        let fixture = install_test_terminal_peer(ws);
                        show_test_snapshot(ws, view(revision, creator, flavor));
                        install_test_mirror(ws, "b1", Pane::new(0).unwrap());
                        assert!(ws.is_terminal_block("b1"), "{case}");
                        for title in ["Clear Terminal", "Reset Terminal"] {
                            assert_eq!(enabled(ws, title), terminal, "{title}: {case}");
                        }
                        assert!(enabled(ws, "Paste") && enabled(ws, "Select All"), "{case}");
                        for (cmd, why) in [
                            (Command::ClearTerminal, "Only a terminal pane can be cleared"),
                            (Command::ResetTerminal, "Only a terminal pane can be reset"),
                        ] {
                            ws.toast = None;
                            ws.command(cmd, cx);
                            let said = ws.toast.as_ref().map(|toast| toast.text.to_string());
                            assert_eq!(said.as_deref(), (!terminal).then_some(why), "{case}");
                        }
                        ws.call("fixture.after", json!({}));
                        fixture
                    })
                    .unwrap();
                let expected: &[_] = if terminal { &["clear", "reset"] } else { &[] };
                rt.block_on(async {
                    let mut called = Vec::new();
                    loop {
                        let rpc = timeout(Duration::from_secs(3), request(&mut peer)).await.expect(&case);
                        match rpc["method"].as_str().unwrap() {
                            "fixture.after" => break,
                            "block.method" => called.push(rpc["payload"]["method"].as_str().unwrap().to_owned()),
                            _ => {}
                        }
                    }
                    assert_eq!(called, expected, "{case}");
                });
            }
        }
    });
}
