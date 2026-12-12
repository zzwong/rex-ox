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
            ws.local_server = ws.endpoint().to_owned();
            ws.take_keymap(&keymap);
            ws.surface.focus.focus(window, cx);
            peer
        })
        .unwrap()
}

pub(crate) fn request_question(ws: &mut Workspace, prompt: Value, window: &mut Window, cx: &mut Context<Workspace>) {
    ws.prompt_requested(ws.accepted_epoch(), &json!({"call_id": "ask", "prompt": prompt}), Instant::now(), window, cx);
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
            ws.dismiss_palette(window, cx);
        })
        .unwrap();
}

fn click_question_chip(workspace: WindowHandle<Workspace>, layout: ToolbarLayout, cx: &mut App) {
    use super::drag_resize::{down, input, motion, up};

    let chip = cx
        .update_window(workspace.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let frame = crate::chrome::client_frame_insets(window.window_decorations());
            let center = px(crate::stage::GAP + 14.0);
            let y = if layout.is_below() {
                window.viewport_size().height - frame.bottom - center
            } else {
                frame.top + px(crate::stage::GAP + crate::header::HEADER) + center
            };
            gpui_kit::point(window.viewport_size().width - frame.right - px(30.0), y)
        })
        .unwrap();
    input(workspace, cx, [motion(chip, None), down(chip), up(chip)]);
}

#[::core::prelude::v1::test]
fn quick_question_chip_keeps_the_card_and_focus_in_quick_terminal() {
    question_owner("quick_question_chip_keeps_the_card_and_focus_in_quick_terminal", true);
}

#[::core::prelude::v1::test]
fn ordinary_question_keeps_the_card_and_focus_in_the_ordinary_window() {
    question_owner("ordinary_question_keeps_the_card_and_focus_in_the_ordinary_window", false);
}

fn question_owner(name: &str, from_quick: bool) {
    const HOST: &str = "unix:///fixture/questions.sock";
    with_test_clipboard_workspace_at(module_path!(), name, HOST, |main, app| {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        app.update(|cx| {
            crate::quick_terminal::install(rt.handle(), HOST.into(), cx);
            main.update(cx, |ws, window, cx| ws.command_in(Command::ToggleQuickTerminal, window, cx)).unwrap();
        });
        app.run_until_parked();
        let quick = app.update(|cx| workspace_windows(cx).into_iter().find(|w| *w != main).unwrap());
        let (owner, other) = if from_quick { (quick, main) } else { (main, quick) };
        let _peers = app.update(|cx| [main, quick].map(|w| setup_pane(w, cx, json!({}))));
        app.update(|cx| owner.update(cx, |_, window, _| window.activate_window()).unwrap());
        app.run_until_parked();
        app.update(|cx| {
            // Rex delivers the same question to both eligible control connections.
            other
                .update(cx, |ws, window, cx| {
                    assert!(!window.is_window_active());
                    ask(ws, window, cx);
                })
                .unwrap();
            owner
                .update(cx, |ws, window, cx| {
                    assert!(window.is_window_active());
                    if from_quick {
                        ws.settings.toolbar_layout = ToolbarLayout::Above;
                        ws.note_pane_key();
                    }
                    ask(ws, window, cx);
                })
                .unwrap();
            if from_quick {
                assert!(owner.read(cx).unwrap().has_waiting_question());
                click_question_chip(owner, ToolbarLayout::Above, cx);
            }
        });
        app.run_until_parked();
        app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    assert!(ws.has_script_question_card());
                    assert!(ws.palette.as_ref().unwrap().input.read(cx).focus_handle(cx).is_focused(window));
                    assert!(!ws.surface.focus.is_focused(window));
                    assert!(ws.quick_dialog_open(window));
                })
                .unwrap();
            other
                .update(cx, |ws, window, _| {
                    assert!(!ws.has_script_question_card(), "the background window opened a second card");
                    assert!(ws.has_waiting_question());
                    assert!(ws.surface.focus.is_focused(window));
                })
                .unwrap();
            dispatch_key(owner, cx, Keystroke::parse("escape").unwrap());
            owner
                .update(cx, |ws, window, _| {
                    assert!(!ws.has_script_question_card());
                    assert!(ws.surface.focus.is_focused(window));
                })
                .unwrap();
        });
    });
}

#[::core::prelude::v1::test]
fn compact_question_chip_opens_the_waiting_question_in_every_toolbar_layout() {
    with_test_workspace(
        module_path!(),
        "compact_question_chip_opens_the_waiting_question_in_every_toolbar_layout",
        |workspace, cx| {
            let (_rt, _peer) = setup_pane(workspace, cx, json!({}));
            for layout in [ToolbarLayout::Above, ToolbarLayout::Below, ToolbarLayout::Left, ToolbarLayout::Right] {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.role = WorkspaceRole::Quick;
                        ws.settings.toolbar_layout = layout;
                        // Compact chrome omits navigation even when the ordinary sidebar is open.
                        ws.sidebar_open = true;
                        assert!(ws.palette.is_none());
                        assert!(!ws.popover_has_keys());
                        ws.note_pane_key();
                        ask(ws, window, cx);
                        assert!(ws.has_waiting_question());
                        assert!(!ws.has_script_question_card());
                    })
                    .unwrap();
                click_question_chip(workspace, layout, cx);
                workspace
                    .update(cx, |ws, window, cx| {
                        assert!(ws.has_script_question_card(), "{layout:?}: the floating chip must open the question");
                        assert!(!ws.has_waiting_question());
                        ws.dismiss_palette(window, cx);
                    })
                    .unwrap();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn quick_waiting_question_leaves_pane_header_buttons_clickable_in_both_styles() {
    use super::drag_resize::{down, input, motion, up};
    use crate::{
        header::{BTN, BTN_INSET, BTN_PITCH, HeaderBtn, bar},
        settings::{HeaderMode, PaneStyle},
    };

    with_test_workspace(
        module_path!(),
        "quick_waiting_question_leaves_pane_header_buttons_clickable_in_both_styles",
        |workspace, cx| {
            let (_rt, _peer) = setup_pane(workspace, cx, json!({}));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.role = WorkspaceRole::Quick;
                    ws.settings.toolbar_layout = ToolbarLayout::Above;
                    ws.settings.pane_headers = HeaderMode::Always;
                    // A second pane enables Close on the rightmost header.
                    show_test_snapshot(
                        ws,
                        json!({"active_window_id":"w", "windows":[{
                            "window_id":"w", "focused_block_id":"right", "layers":[{"kind":"tiled",
                                "layout":{"split":{"direction":"horizontal", "ratio":0.5,
                                    "before":{"block_id":"left"}, "after":{"block_id":"right"}}},
                                "blocks":[{"block_id":"left"},{"block_id":"right"}]
                            }]
                        }]}),
                    );
                    ws.note_pane_key();
                    ask(ws, window, cx);
                })
                .unwrap();
            for style in [PaneStyle::Comfortable, PaneStyle::Compact] {
                workspace
                    .update(cx, |ws, _, cx| {
                        ws.settings.pane_style = style;
                        cx.notify();
                    })
                    .unwrap();
                cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                let pane = workspace.read(cx).unwrap().painted_bounds("right").unwrap();
                for (button, slot) in [(HeaderBtn::SplitRight, 4.), (HeaderBtn::SplitDown, 3.), (HeaderBtn::Close, 0.)]
                {
                    let at = gpui_kit::point(
                        pane.right() - px(BTN_INSET + BTN / 2. + slot * BTN_PITCH),
                        bar(pane).center().y,
                    );
                    let hit = workspace.read(cx).unwrap().button_at(at).unwrap();
                    assert_eq!(hit.btn, button);
                    assert!(hit.enabled);
                    // Dispatch through the rendered hitboxes: button_at alone ignores overlays.
                    input(workspace, cx, [motion(at, None), down(at)]);
                    let ws = workspace.read(cx).unwrap();
                    assert!(ws.has_waiting_question());
                    assert!(
                        matches!(&ws.surface.drag, Some(Drag::HeaderButton { block, btn, .. }) if block == "right" && *btn == button),
                        "{style:?}: {button:?} did not receive the press"
                    );
                    input(workspace, cx, [up(pane.center())]);
                }
            }
        },
    );
}

#[::core::prelude::v1::test]
fn quick_terminal_blur_protection_tracks_the_open_script_question_card() {
    with_test_workspace(
        module_path!(),
        "quick_terminal_blur_protection_tracks_the_open_script_question_card",
        |workspace, cx| {
            let (_rt, _peer) = setup_pane(workspace, cx, json!({}));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.role = WorkspaceRole::Quick;
                    assert!(!ws.quick_dialog_open(window));
                    ws.note_pane_key();
                    ask(ws, window, cx);
                    assert!(ws.has_waiting_question());
                    assert!(!ws.has_script_question_card());
                    assert!(!ws.quick_dialog_open(window), "a queued question must not prevent blur-hide");

                    assert!(ws.open_waiting_question(window, cx));
                    assert!(!ws.has_waiting_question());
                    assert!(ws.has_script_question_card());
                    assert!(ws.quick_dialog_open(window), "the open question card must prevent blur-hide");

                    ws.dismiss_palette(window, cx);
                    assert!(!ws.has_waiting_question());
                    assert!(!ws.has_script_question_card());
                    assert!(!ws.quick_dialog_open(window), "dismissing the card must release blur protection");
                })
                .unwrap();
        },
    );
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
                    assert!(ws.surface.marked_text.is_none());
                    ask(ws, window, cx);
                    assert!(ws.has_waiting_question(), "a question must not interrupt invisible Compose");
                    assert!(ws.surface.focus.is_focused(window));
                })
                .unwrap();
        },
    );
}
