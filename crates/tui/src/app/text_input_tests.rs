use super::{terminal_key_tests::type_bytes, test_peer::Peer, tests::no_request, *};

async fn fixture() -> (App, Peer) {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
    let (ctl, _) = connected.unwrap();
    let view = json!({
        "session_id": "s", "active_window_id": "w", "revision": 1,
        "windows": [{"window_id": "w", "focused_block_id": "a", "layers": [{
            "kind": "tiled",
            "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "a"}, "after": {"block_id": "b"}}},
            "blocks": [{"block_id": "a", "flavor": "com.superlogical.terminal.shell", "owner": "fixture"},
                       {"block_id": "b", "flavor": "fixture", "owner": "other"}]
        }]}]
    });
    let mut app = App::new(
        endpoint,
        ctl,
        "s".into(),
        (1, view),
        (100, 24),
        stream::bounded_channel().0,
        mpsc::unbounded_channel().0,
    );
    app.host_key_events = true;
    app.terminals.ensure_terminal("a", true, |_| watch::channel(()).0);
    app.render_to(&mut Vec::new()).unwrap();
    let resize = tokio::time::timeout(Duration::from_secs(3), peer.next()).await.unwrap();
    assert_eq!(resize["method"], "block.method");
    assert_eq!(resize["payload"]["method"], "resize");
    (app, peer)
}

fn screen(app: &mut App) -> Vec<String> {
    app.render_to(&mut Vec::new()).unwrap();
    let frame = app.prev.as_ref().unwrap();
    (0..frame.rows).map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect()).collect()
}

fn assert_field(app: &mut App, prompt: &str, expected: &str) {
    let lines = screen(app);
    let actual = if prompt.is_empty() {
        let label = lines.iter().position(|line| line.contains("Local ")).expect("transfer field label");
        lines[label + 1].trim_matches([' ', '│'])
    } else {
        lines.iter().find_map(|line| line.split_once(prompt)).expect("filter field").1.trim_end_matches([' ', '│'])
    };
    assert_eq!(actual, expected);
    assert!(!lines.iter().any(|line| line.contains("without control characters")));
}

async fn edit_filter(open: impl FnOnce(&mut App), prompt: &str) {
    let (mut app, mut peer) = fixture().await;
    open(&mut app);
    if matches!(app.overlay, Some(Overlay::Commands { .. })) {
        let version = peer.next().await;
        assert_eq!(version["method"], "server.version");
        peer.answer(&version, json!({"rex_version": "1.0.1"})).await;
    }
    assert_field(&mut app, prompt, "");
    type_bytes(&mut app, b"A\x1b[0;;101:769uZ");
    assert_field(&mut app, prompt, "Ae\u{301}Z");
    // The text attached to Backspace must not override the editing key.
    type_bytes(&mut app, b"\x1b[127;;120u");
    assert_field(&mut app, prompt, "Ae\u{301}");
    type_bytes(&mut app, b"\x7f");
    assert_field(&mut app, prompt, "A");
    type_bytes(&mut app, b"\x1b[0;;0:128105:8205:128105:8205:128103:8205:128102:10:133u");
    assert_field(&mut app, prompt, "A👩‍👩‍👧‍👦");
    type_bytes(&mut app, b"\x7f");
    assert_field(&mut app, prompt, "A");
    no_request(&mut peer).await;
}

#[tokio::test]
async fn command_palette() {
    edit_filter(|app| type_bytes(app, b"\x1d?"), "Filter: ").await;
}

#[tokio::test]
async fn session_search() {
    edit_filter(
        |app| {
            let mut picker = SessionPicker::new(1, 1);
            picker.start_search();
            app.show_overlay(Overlay::Sessions(Box::new(picker)));
        },
        "Filter: ",
    )
    .await;
}

#[tokio::test]
async fn activity_list() {
    edit_filter(App::open_activity, "Filter: ").await;
}

#[tokio::test]
async fn pane_picker() {
    edit_filter(|app| type_bytes(app, b"\x1dw"), "Filter: ").await;
}

#[tokio::test]
async fn upload_path() {
    edit_filter(|app| type_bytes(app, b"\x1du"), "").await;
}

#[tokio::test]
async fn download_path() {
    edit_filter(|app| type_bytes(app, b"\x1dD"), "").await;
}

#[tokio::test]
async fn name_fields() {
    let (mut app, mut peer) = fixture().await;
    let picker = app.picker_request;
    for kind in [
        PromptKind::rename(&app, 1, Some("w".into())),
        PromptKind::rename(&app, 1, None),
        PromptKind::NewSession { picker, connection: 1 },
    ] {
        app.show_overlay(Overlay::Prompt { kind, text: String::new() });
        app.render_to(&mut Vec::new()).unwrap();
        let assert_name = |app: &App, expected: &str| {
            let Some(Overlay::Prompt { text, .. }) = &app.overlay else { panic!("name field closed") };
            assert_eq!(text, expected);
        };
        type_bytes(&mut app, b"A\x1b[0;;101:769uZ");
        assert_name(&app, "Ae\u{301}Z");
        type_bytes(&mut app, b"\x7f\x7f");
        assert_name(&app, "A");
        type_bytes(&mut app, b"\x1b[0;;128105:8205:128105:8205:128103:8205:128102u");
        assert_name(&app, "A👩‍👩‍👧‍👦");
        type_bytes(&mut app, b"\x7f");
        assert_name(&app, "A");
    }
    no_request(&mut peer).await;
}
