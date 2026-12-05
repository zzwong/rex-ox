use super::{Pane, TerminalMethod, TerminalSample, json, tab_terminal_title};

#[::core::prelude::v1::test]
fn a_terminal_title_reply_belongs_only_to_its_client_and_connection() {
    let reply = |client: &str, connection, seq, title| TerminalSample {
        client: client.into(),
        connection,
        session: "s".into(),
        block: "b".into(),
        method: TerminalMethod::Title,
        value: json!({"title": title}),
        seq,
    };
    let mut activity = crate::activity::Activity::default();
    reply("observer", 2, 50, "Old host").apply("workspace", 2, &mut activity);
    assert!(activity.titles("b").is_none());
    reply("workspace", 1, 51, "Old connection").apply("workspace", 2, &mut activity);
    assert!(activity.titles("b").is_none());
    reply("workspace", 2, 1, "Current title").apply("workspace", 2, &mut activity);
    assert_eq!(activity.titles("b").unwrap().control.as_ref().unwrap().text, "Current title");
}

#[::core::prelude::v1::test]
fn handoff_title_is_used_only_until_the_pane_is_ready() {
    let cached = || Some("Observed title");
    assert_eq!(tab_terminal_title(None, cached).as_deref(), Some("Observed title"));
    let waiting = Pane::new(1).unwrap();
    assert_eq!(tab_terminal_title(Some(&waiting), cached).as_deref(), Some("Observed title"));

    let terminal =
        ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 12, rows: 3, max_scrollback: 0 }).unwrap();
    let mut ready = Pane::for_terminal(terminal).unwrap();
    ready.feed_local(b"\x1b]2;Live title\x07");
    assert_eq!(tab_terminal_title(Some(&ready), cached).as_deref(), Some("Live title"));
    ready.feed_local(b"\x1b]2;\x07");
    assert_eq!(tab_terminal_title(Some(&ready), cached), None);
}

#[::core::prelude::v1::test]
fn resolved_title_uses_the_handoff_cache_until_the_mirror_is_ready() {
    use crate::workspace::tests::{feed_test_terminal, install_test_mirror, with_test_workspace};

    with_test_workspace(module_path!(), "resolved_title_uses_the_handoff_cache_until_the_mirror_is_ready", |ws, cx| {
        ws.update(cx, |ws, _, _| {
            ws.activity.carry_mirror_title("session", "pane", Some("Cached title".into()));
            let title = |ws: &crate::workspace::Workspace| ws.resolved_terminal_title("pane", None, Some("View title"));
            assert_eq!(title(ws).as_deref(), Some("Cached title"));

            install_test_mirror(ws, "pane", Pane::new(1).unwrap());
            assert_eq!(title(ws).as_deref(), Some("Cached title"));

            let terminal =
                ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 12, rows: 3, max_scrollback: 0 })
                    .unwrap();
            let mut ready = Pane::for_terminal(terminal).unwrap();
            ready.feed_local(b"\x1b]2;Live title\x07");
            install_test_mirror(ws, "pane", ready);
            assert_eq!(title(ws).as_deref(), Some("Live title"));

            feed_test_terminal(ws, "pane", b"\x1b]2;\x07");
            assert_eq!(title(ws).as_deref(), Some("View title"));
        })
        .unwrap();
    });
}
