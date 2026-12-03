use super::*;
use futures::StreamExt;

pub(crate) fn dispatch_key(workspace: WindowHandle<Workspace>, cx: &mut App, key: Keystroke) {
    cx.update_window(workspace.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent { keystroke: key, is_held: false, prefer_character_input: false }),
            cx,
        );
    })
    .unwrap();
}

pub(crate) fn setup_pane(
    workspace: WindowHandle<Workspace>,
    cx: &mut App,
    keymap: Value,
) -> (tokio::runtime::Runtime, TestPeer) {
    workspace
        .update(cx, |ws, window, cx| {
            let peer = install_test_terminal_peer(ws);
            ws.local_server = ws.server.clone();
            ws.take_keymap(&keymap);
            ws.focus.focus(window, cx);
            peer
        })
        .unwrap()
}

pub(crate) fn request_question(ws: &mut Workspace, prompt: Value, window: &mut Window, cx: &mut Context<Workspace>) {
    ws.prompt_requested(
        ws.control_connection,
        &json!({"call_id": "ask", "prompt": prompt}),
        Instant::now(),
        window,
        cx,
    );
    ws.settle_prompts(window, cx);
}

fn ask(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    request_question(ws, json!({"kind": "input"}), window, cx);
}

fn ask_while_palette_open(workspace: WindowHandle<Workspace>, cx: &mut App) {
    workspace
        .update(cx, |ws, window, cx| {
            ws.open_palette(crate::palette::Mode::Commands, window, cx);
            ask(ws, window, cx);
            assert!(ws.has_waiting_question());
            ws.close_palette(window, cx);
        })
        .unwrap();
}

fn expect_pane_key(rt: &tokio::runtime::Runtime, peer: &mut TestPeer, key: &str) {
    let request = rt.block_on(async {
        let message = tokio::time::timeout(Duration::from_secs(2), peer.next())
            .await
            .expect("no key reached the pane")
            .unwrap()
            .unwrap();
        serde_json::from_str::<Value>(&message.into_text().unwrap()).unwrap()
    });
    assert_eq!(request["method"], "client.key");
    assert_eq!(request["payload"]["key"]["key"], key);
}

#[::core::prelude::v1::test]
fn mode_blocked_palette_shortcut_reaches_the_pane() {
    with_test_workspace(module_path!(), "mode_blocked_palette_shortcut_reaches_the_pane", |workspace, cx| {
        let (rt, mut peer) = setup_pane(
            workspace,
            cx,
            json!({
                "bindings": [{"keys": ["f9"], "action": "client.palette.toggle"}],
                "modes": [{"name": "nav", "blocked": [["f9"]]}],
            }),
        );
        workspace.update(cx, |ws, _, _| ws.key_state.enter("nav", false)).unwrap();
        ask_while_palette_open(workspace, cx);
        dispatch_key(workspace, cx, Keystroke::parse("f9").unwrap());
        let ws = workspace.read(cx).unwrap();
        assert!(ws.palette.is_none(), "a blocked palette binding must not open the question");
        assert!(ws.has_waiting_question());
        expect_pane_key(&rt, &mut peer, "f9");
    });
}

#[::core::prelude::v1::test]
fn mode_sequence_open_palette_opens_the_waiting_question() {
    with_test_workspace(module_path!(), "mode_sequence_open_palette_opens_the_waiting_question", |workspace, cx| {
        let (_rt, _peer) = setup_pane(
            workspace,
            cx,
            json!({
                "bindings": [{"keys": ["f8", "f9"], "action": "client.palette.toggle", "mode": "nav"}],
                "modes": [{"name": "nav"}],
            }),
        );
        workspace.update(cx, |ws, _, _| ws.key_state.enter("nav", true)).unwrap();
        ask_while_palette_open(workspace, cx);
        dispatch_key(workspace, cx, Keystroke::parse("f8").unwrap());
        assert!(workspace.read(cx).unwrap().palette.is_none());
        dispatch_key(workspace, cx, Keystroke::parse("f9").unwrap());
        let ws = workspace.read(cx).unwrap();
        assert!(ws.has_script_question_card(), "the resolved binding must open the question, not Commands");
        assert!(!ws.has_waiting_question());
        assert!(ws.key_state.modes.is_empty());
    });
}

#[::core::prelude::v1::test]
fn script_question_waits_while_sidebar_activity_has_focus() {
    with_test_workspace(module_path!(), "script_question_waits_while_sidebar_activity_has_focus", |workspace, cx| {
        let (_rt, _peer) = setup_pane(workspace, cx, json!({}));
        workspace
            .update(cx, |ws, window, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Left;
                ws.command_in(Command::ViewActivity, window, cx);
                assert!(ws.activity_sidebar && ws.activity_focus.is_focused(window));
                ask(ws, window, cx);
                assert!(ws.has_waiting_question());
                assert!(ws.activity_focus.is_focused(window));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn script_question_waiting_opens_with_leader_p() {
    with_test_workspace(module_path!(), "script_question_waiting_opens_with_leader_p", |workspace, cx| {
        let (_rt, _peer) = setup_pane(workspace, cx, json!({}));
        ask_while_palette_open(workspace, cx);
        workspace.update(cx, |ws, window, cx| ws.command_in(Command::Leader, window, cx)).unwrap();
        assert!(workspace.read(cx).unwrap().leader.is_some());
        dispatch_key(workspace, cx, Keystroke::parse("p").unwrap());
        let ws = workspace.read(cx).unwrap();
        assert!(ws.has_script_question_card(), "Leader → p must open the question, not Commands");
        assert!(!ws.has_waiting_question());
    });
}

#[::core::prelude::v1::test]
fn send_key_binding_keeps_the_question_waiting() {
    with_test_workspace(module_path!(), "send_key_binding_keeps_the_question_waiting", |workspace, cx| {
        let (rt, mut peer) = setup_pane(
            workspace,
            cx,
            json!({"bindings": [{"keys": ["f9"], "action": "pane.send_key", "args": {"key": "f5"}}]}),
        );
        dispatch_key(workspace, cx, Keystroke::parse("f9").unwrap());
        workspace.update(cx, ask).unwrap();
        let ws = workspace.read(cx).unwrap();
        assert!(ws.palette.is_none(), "a question must not interrupt a key sent by a binding");
        assert!(ws.has_waiting_question());
        expect_pane_key(&rt, &mut peer, "f5");
    });
}

#[::core::prelude::v1::test]
fn compose_key_without_marked_text_keeps_the_question_waiting() {
    with_test_workspace(
        module_path!(),
        "compose_key_without_marked_text_keeps_the_question_waiting",
        |workspace, cx| {
            let (_rt, _peer) = setup_pane(workspace, cx, json!({}));
            dispatch_key(
                workspace,
                cx,
                Keystroke { key: "multi_key".into(), key_char: None, modifiers: Modifiers::default() },
            );
            workspace
                .update(cx, |ws, window, cx| {
                    assert!(ws.marked_text.is_none());
                    ask(ws, window, cx);
                    assert!(ws.has_waiting_question(), "a question must not interrupt invisible Compose");
                    assert!(ws.focus.is_focused(window));
                })
                .unwrap();
        },
    );
}
