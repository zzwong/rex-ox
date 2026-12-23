mod close_click;
mod close_empty_session;
pub(super) mod drag_resize;
mod link_status;
mod lost_close;
mod script_question_routing;
mod stage_scope;
mod tab_transition;

use std::sync::Arc;

use gpui_kit::Modifiers;
use serde_json::json;

use super::{switching::SessionTarget, *};
use crate::settings::ToolbarLayout;

#[::core::prelude::v1::test]
fn new_windows_and_empty_servers_create_but_existing_sessions_only_attach() {
    use InitialSession::{Attach, Create, Resolve, Transfer};

    let existing = [session::SessionEntry { id: "id".into(), label: "work".into() }];
    assert!(Opening::QuickTerminal.initial_session(&existing).is_err());
    assert_eq!(Opening::NewSession(Box::default()).initial_session(&existing).unwrap(), Create(None));
    let titled = Opening::NewSession(Box::new(crate::launch_request::Shell {
        label: Some("Lab Alpha".into()),
        ..Default::default()
    }));
    assert_eq!(titled.initial_session(&existing).unwrap(), Create(Some("Lab Alpha")));
    assert_eq!(Opening::Pick(None).initial_session(&[]).unwrap(), Create(Some("main")));
    assert_eq!(Opening::Restore("gone".into()).initial_session(&[]).unwrap(), Create(Some("main")));
    assert_eq!(Opening::Pick(None).initial_session(&existing).unwrap(), Attach("id"));
    assert_eq!(Opening::Pick(Some("work".into())).initial_session(&existing).unwrap(), Resolve("work"));
    assert_eq!(Opening::Restore("id".into()).initial_session(&existing).unwrap(), Attach("id"));
    assert_eq!(Opening::Restore("gone".into()).initial_session(&existing).unwrap(), Attach("id"));
    assert_eq!(
        Opening::Transferred { id: "id".into(), tab: "w".into(), name: "work".into() }.initial_session(&[]).unwrap(),
        Transfer { id: "id", tab: "w", name: "work" }
    );
}

#[::core::prelude::v1::test]
fn remote_onboarding_disables_agents_and_cannot_submit_a_migration_split() {
    use crate::onboarding::{MigrationChoice, MigrationPage};

    let local = "/lab/local.sock";
    let status = crate::integrations::parse_status_json(r#"{"harnesses":[{"id":"pi","detected":true,"items":[]}]}"#);
    let local_page = MigrationPage::new("unix:///lab/local.sock", local, Some(&status), Some(true));
    assert!(local_page.agent_enabled("pi"));
    assert!(local_page.split("session", "walkthrough", "pi").is_some());
    for destination in ["unix:///lab/remote.sock", "http://127.0.0.1:4321", "ssh://terminal.example"] {
        let page = MigrationPage::new(destination, local, Some(&status), Some(true));
        assert!(!page.agent_enabled("pi"));
        assert!(!page.agent_enabled("agy"));
        assert_eq!(page.agent_note("codex"), None);
        assert_eq!(MigrationPage::new(destination, local, None, None).agent_note("pi"), None);
        assert!(!page.can_continue(Some(MigrationChoice::Agent("pi"))));
        assert!(page.can_continue(Some(MigrationChoice::Skip)));
        assert_eq!(
            page.caption(Some(MigrationChoice::Skip)),
            "Agents start from here only on this computer's server. Copy the prompt to use one anywhere."
        );
        assert!(page.split("session", "walkthrough", "pi").is_none());
    }
}

#[::core::prelude::v1::test]
fn restart_waits_for_ordered_paste_and_every_addressed_write_reply() {
    use super::creation_tests::{answer, request};
    use crate::updates::{
        idle,
        restart::{self, Blocked},
    };
    let mut app = gpui_kit::TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    app.update(|cx| {
        restart::Restart::default().install(true, cx);
        idle::install(cx);
    });
    let handle = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    let (rt, mut peer) = handle.update(&mut app, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
    gpui_kit::VisualTestContext::from_window(handle.into(), &app).deactivate_window();
    app.simulate_window_visibility_change(handle.into(), gpui_kit::WindowVisibility::Hidden);
    let check = |app: &mut gpui_kit::TestAppContext, expected: Option<Blocked>| {
        app.update(|cx| {
            assert_eq!(restart::blocked(cx), expected);
            assert_eq!(idle::blocker("Wayland", cx), expected.map(Blocked::reason));
        })
    };
    check(&mut app, None);
    let mut queue = handle
        .update(&mut app, |ws, _, cx| {
            let (tx, rx) = super::ordered_queue::channel();
            ws.ordered_tx = Some(tx);
            ws.queue_pane_paste(Some("b1".into()), super::image_paste::PasteContent::Text("alpha".into()), cx);
            rx
        })
        .unwrap();
    check(&mut app, Some(Blocked::Input));
    drop(queue.try_recv().unwrap());
    check(&mut app, None);
    let input = handle.update(&mut app, |ws, _, _| ws.input.clone().unwrap()).unwrap();
    input.paste("s1", "b1", &"x".repeat(1_100_000), true);
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut bytes = 0;
            while bytes < 1_100_012 {
                let rpc = request(&mut peer).await;
                let chunk = rpc["payload"]["args"]["data"].as_str().unwrap();
                if bytes == 0 {
                    assert!(chunk.starts_with("\x1b[200~") && chunk.len() < 1_100_000);
                }
                bytes += chunk.len();
                check(&mut app, Some(Blocked::Input));
                answer(&mut peer, &rpc, json!({"payload": {}})).await;
            }
            while input.has_pending_input() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    });
    check(&mut app, None);
}

#[::core::prelude::v1::test]
fn restart_waits_for_queued_close_but_not_a_refusal() {
    use super::creation_tests::{answer, request};
    use crate::updates::restart;

    let mut app = gpui_kit::TestAppContext::single();
    app.update(|cx| restart::Restart::default().install(true, cx));
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let window = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    let (rt, mut peer) = window
        .update(&mut app, |ws, _, _| {
            let peer = install_ordered_test_terminal_peer(ws);
            ws.queue_undoable_close(
                ws.accepted_epoch(),
                "block.close",
                json!({"session_id":"fixture", "block_id":"b1"}),
            );
            peer
        })
        .unwrap();
    let blocked = || {
        app.update(|cx| restart::blocked_with(crate::attachments::UndoConsent::through_now(), cx))
            .is_some_and(|reason| reason.reason().contains("Undo Close"))
    };
    assert!(blocked());
    rt.block_on(async {
        let attach = request(&mut peer).await;
        assert_eq!(attach["method"], "session.attach");
        assert!(blocked());
        answer(&mut peer, &attach, json!({"error":{"code":"not_found","message":"gone"}})).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while blocked() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    });
    assert_eq!(app.update(restart::blocked), None);
}

#[::core::prelude::v1::test]
fn late_close_blocks_restart_for_the_full_hold_after_its_reply() {
    use super::creation_tests::{answer, request};
    use crate::{
        attachments::UndoConsent,
        updates::restart::{self, Blocked},
    };
    use tokio::time::{advance, pause, resume, timeout};

    let mut app = gpui_kit::TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    app.update(|cx| restart::Restart::default().install(true, cx));
    let window = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    let (rt, mut peer, mut replies) = window
        .update(&mut app, |ws, _, _| {
            let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
            let replies = start_ordered_worker(ws, &rt);
            ws.queue_undoable_close(
                ws.accepted_epoch(),
                "session.close_window",
                json!({"session_id":"fixture", "window_id":"other"}),
            );
            (rt, peer, replies)
        })
        .unwrap();
    let wait = Duration::from_secs(5);
    rt.block_on(async {
        let attach = timeout(wait, request(&mut peer)).await.unwrap();
        assert_eq!(attach["method"], "session.attach");
        let view = json!({"session_id":"fixture", "revision":4, "windows":[{"window_id":"w1"},{"window_id":"other"}]});
        answer(&mut peer, &attach, json!({"payload":{"view":view}})).await;
        let close = timeout(wait, request(&mut peer)).await.unwrap();
        assert_eq!(close["method"], "session.close_window");
        assert_eq!(close["payload"]["undoable_for_secs"], 60);
        pause();
        advance(Duration::from_secs(16)).await;
        assert!(matches!(timeout(wait, replies.recv()).await.unwrap(), Some(Msg::Status(_))));
        advance(Duration::from_secs(18)).await;
        let before_reply = UndoConsent::through_now();
        assert_eq!(app.update(restart::blocked), Some(Blocked::UnconfirmedClose));
        assert_eq!(app.update(|cx| restart::blocked_with(before_reply, cx)), None);
        resume();
        // Undo holds the same transaction across its request. The restart
        // check must not wait for that transaction to finish to revoke consent.
        let (gate, connection) =
            window.update(&mut app, |ws, _, _| (ws.attachments.clone().unwrap(), ws.accepted_epoch())).unwrap();
        let busy = gate.begin(connection).await.unwrap();
        answer(&mut peer, &close, json!({"payload":{"revision":5}})).await;
        timeout(wait, async {
            while app.update(|cx| restart::blocked_with(before_reply, cx)).is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("late success must invalidate consent before attachment cleanup");
        let after_reply = UndoConsent::through_now();
        drop(busy);
        timeout(wait, async {
            while app.update(restart::blocked) == Some(Blocked::UnconfirmedClose) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(app.update(|cx| restart::blocked_with(before_reply, cx)), Some(Blocked::UndoClose));
        assert_eq!(app.update(|cx| restart::blocked_with(after_reply, cx)), None);
        pause();
        advance(Duration::from_secs(45)).await;
        assert_eq!(
            app.update(restart::blocked),
            Some(Blocked::UndoClose),
            "the local timeout is not evidence of processing"
        );
        // Keep the mock socket live across the control's 50-second silence
        // limit and check that the worker did not send the close again.
        resume();
        let ctl = window.update(&mut app, |ws, _, _| ws.installed_control().unwrap().clone()).unwrap();
        let read = ctl.request("session.view", json!({"session_id":"fixture"}));
        let next = timeout(wait, request(&mut peer)).await.unwrap();
        assert_eq!(next["method"], "session.view");
        answer(&mut peer, &next, json!({"payload":{"revision":5}})).await;
        timeout(wait, read).await.unwrap().unwrap();
        pause();
        advance(Duration::from_secs(17)).await;
        assert_eq!(app.update(restart::blocked), None);
    });
}

#[::core::prelude::v1::test]
fn restart_waits_for_boolean_undo_at_r31() {
    check_undo_blocker(31, "session.close_window", 60);
}

#[::core::prelude::v1::test]
fn restart_waits_for_timed_pane_undo_at_r33() {
    check_undo_blocker(33, "block.close", 600);
}

#[::core::prelude::v1::test]
fn restart_waits_for_session_undo_without_a_direct_attachment() {
    check_undo_blocker(41, "session.destroy", 600);
}

fn check_undo_blocker(revision: u64, method: &str, seconds: u64) {
    use crate::updates::{idle, restart};
    use rex_core::session::close::UndoHold;

    let mut app = gpui_kit::TestAppContext::single();
    app.update(|cx| {
        restart::Restart::default().install(true, cx);
        idle::install(cx);
    });
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let window = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    gpui_kit::VisualTestContext::from_window(window.into(), &app).deactivate_window();
    app.simulate_window_visibility_change(window.into(), gpui_kit::WindowVisibility::Hidden);
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (control, _peer) =
            tokio::join!(Control::connect(&endpoint), accept_test_peer_with_revision(&listener, false, revision));
        let (ctl, _events) = control.unwrap();
        let connection = ctl.connection();
        let attachments = Attachments::new(ctl.clone(), connection, "fixture".into());
        window
            .update(&mut app, |ws, _, _| {
                install_test_terminal_control(ws, ctl, rt.handle().clone(), |error| panic!("{error}"));
                ws.attachments = Some(attachments.clone());
            })
            .unwrap();
        let blocker = || app.update(|cx| idle::blocker("Wayland", cx));
        assert_eq!(blocker(), None);
        tokio::time::pause();
        let session = if method == "session.destroy" { "other" } else { "fixture" };
        let mut tx = attachments.begin(connection).await.unwrap();
        let payload = tx.socket.undoable_with_hold(json!({"session_id":session}), UndoHold::Extended).unwrap();
        let hold = crate::attachments::close_lease(&payload);
        tx.finish_close(method, session, hold, (Ok(json!({})), None)).await.unwrap();
        drop(tx);
        assert!(blocker().is_some_and(|reason| reason.contains("Undo Close")));
        tokio::time::advance(Duration::from_secs(seconds)).await;
        assert!(blocker().is_some(), "keep the attachment expiry margin");
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(blocker(), None);
    });
}

#[::core::prelude::v1::test]
fn queued_chunks_join_per_block_in_order() {
    use super::terminal_streams::InstallId;

    let install = |b: &str| InstallId::for_test(if b == "a" { 1 } else { 2 });
    let chunk = |b: &str, s: &str| StreamData {
        install: install(b),
        message: DataMsg::Chunk { block: b.into(), bytes: s.as_bytes().to_vec() },
    };
    let bytes = |m: StreamData| match m.message {
        DataMsg::Chunk { block, bytes } => format!("{block}:{}", String::from_utf8(bytes).unwrap()),
        _ => "other".into(),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    for m in [chunk("a", "2"), chunk("a", "3"), chunk("b", "x"), chunk("a", "4")] {
        tx.send(m).unwrap();
    }
    let mut held = None;
    assert_eq!(bytes(join_chunks(chunk("a", "1"), &mut rx, &mut held)), "a:123");
    assert_eq!(bytes(join_chunks(held.take().unwrap(), &mut rx, &mut held)), "b:x");
    assert_eq!(bytes(held.take().unwrap()), "a:4");
    assert!(rx.try_recv().is_err());

    let big = "y".repeat(MAX_JOINED);
    tx.send(chunk("a", "z")).unwrap();
    assert_eq!(bytes(join_chunks(chunk("a", &big), &mut rx, &mut held)).len(), MAX_JOINED + 2);
    assert!(held.is_none());
    assert_eq!(bytes(rx.try_recv().unwrap()), "a:z");

    // A retired follower of the same block never joins its replacement's output.
    let retired = StreamData { install: InstallId::for_test(3), ..chunk("a", "old") };
    tx.send(chunk("a", "new")).unwrap();
    assert_eq!(bytes(join_chunks(retired, &mut rx, &mut held)), "a:old");
    assert_eq!(bytes(held.take().unwrap()), "a:new");
}

#[::core::prelude::v1::test]
fn invisible_preedit_owns_its_key_and_the_next_key() {
    with_activity_workspace("invisible_preedit_owns_its_key_and_the_next_key", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                let enter = Keystroke::parse("enter").unwrap();
                ws.replace_and_mark_text_in_range(None, "", None, window, cx);
                assert!(ws.surface.marked_text.is_none());
                assert!(ws.composition_owns_key(&enter));
                assert!(ws.composition_owns_key(&enter));
                assert!(!ws.composition_owns_key(&enter), "a canceled compose sequence must not leave the guard armed");
                ws.replace_and_mark_text_in_range(None, "", None, window, cx);
                ws.replace_text_in_range(None, "é", window, cx);
                assert!(!ws.composition_owns_key(&enter));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn compose_can_continue_invisibly_after_visible_preedit() {
    with_activity_workspace("compose_can_continue_invisibly_after_visible_preedit", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                let enter = Keystroke::parse("enter").unwrap();
                for key in ["multi_key", "f", "dead_greek"] {
                    let stroke = Keystroke { key: key.into(), key_char: None, modifiers: Modifiers::default() };
                    ws.replace_and_mark_text_in_range(None, "´", None, window, cx);
                    ws.replace_and_mark_text_in_range(None, "", None, window, cx);
                    assert!(ws.composition_owns_key(&stroke));
                    assert!(ws.composition_owns_key(&enter), "the next key can cancel without a new mark");
                    assert!(!ws.composition_owns_key(&enter));
                }

                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                let tab = KeyDownEvent {
                    keystroke: Keystroke::parse("tab").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                let compose = Keystroke { key: "multi_key".into(), key_char: None, modifiers: Modifiers::default() };
                ws.replace_and_mark_text_in_range(None, "´", None, window, cx);
                ws.replace_and_mark_text_in_range(None, "", None, window, cx);
                assert!(ws.composition_owns_key(&compose));
                let before = ws.surface.cursor_blink_gen;
                ws.tab_key(false, Some(&tab), window, cx);
                assert_eq!(ws.surface.cursor_blink_gen, before, "Tab cancels Compose without reaching the terminal");
                ws.tab_key(false, Some(&tab), window, cx);
                assert_ne!(ws.surface.cursor_blink_gen, before, "the next Tab reaches the terminal normally");
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn clearing_visible_preedit_leaves_enter_for_the_terminal() {
    with_activity_workspace("clearing_visible_preedit_leaves_enter_for_the_terminal", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                assert!(ws.is_terminal_block("b1"));
                let enter = Keystroke::parse("enter").unwrap();
                for commit_first in [false, true] {
                    ws.replace_and_mark_text_in_range(None, "編", None, window, cx);
                    assert!(ws.composition_owns_key(&enter));
                    if commit_first {
                        ws.replace_text_in_range(None, "編", window, cx);
                    }
                    ws.replace_and_mark_text_in_range(None, "", None, window, cx);

                    let before = ws.surface.cursor_blink_gen;
                    ws.on_key_down(
                        &KeyDownEvent { keystroke: enter.clone(), is_held: false, prefer_character_input: false },
                        window,
                        cx,
                    );
                    assert_ne!(ws.surface.cursor_blink_gen, before, "Enter must reach the terminal key path");
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn remote_send_key_requires_a_focused_terminal_with_or_without_a_target() {
    with_activity_workspace("remote_send_key_requires_a_focused_terminal_with_or_without_a_target", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                show_test_snapshot(ws, focused_pane_view("com.superlogical.onboarding.onboarding"));
                for target in [None, Some("b1")] {
                    assert_eq!(
                        ws.check_remote_send_key(target),
                        Err(Refusal::new(Code::Refused, "pane.send_key needs a terminal pane."))
                    );
                }
                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                assert_eq!(ws.check_remote_send_key(None), Ok(()));
                assert_eq!(ws.check_remote_send_key(Some("b1")), Ok(()));
                assert_eq!(
                    ws.check_remote_send_key(Some("b2")),
                    Err(Refusal::new(Code::Refused, "pane.send_key only works on the focused pane."))
                );
            })
            .unwrap();
    });
}

pub(crate) fn seed_test_terminal_follower(ws: &mut Workspace, block: &str) {
    ws.terminals.install_test_follower(block);
}

pub(crate) fn feed_test_terminal(ws: &mut Workspace, block: &str, bytes: &[u8]) {
    let from = if ws.terminals.follows(block) {
        ws.terminals.test_follower(block)
    } else {
        ws.terminals.install_test_follower(block)
    };
    ws.on_data(from.data(DataMsg::Chunk { block: block.to_owned(), bytes: bytes.to_vec() }), std::convert::identity);
    ws.publish_test_parked_frame(block);
}

pub(crate) fn replace_test_terminal_stream(ws: &mut Workspace, block: &str, snapshot: Vec<u8>) {
    let from = ws.terminals.install_test_follower(block);
    ws.on_data(from.data(DataMsg::Open { block: block.to_owned(), nonce: 1 }), std::convert::identity);
    ws.on_data(from.data(DataMsg::Chunk { block: block.to_owned(), bytes: snapshot }), std::convert::identity);
}

/// Shows a local mirror for `block` with no stream behind it, as a mirror
/// kept across a fresh client is. Its follower, if any, is left alone.
pub(crate) fn install_test_mirror(ws: &mut Workspace, block: &str, pane: Pane) {
    ws.terminals.install_fixture(block, pane);
}

/// A ready snapshot of a terminal showing `text`, as a stream's Open sends it.
pub(crate) fn test_terminal_snapshot(cols: u16, rows: u16, text: &[u8]) -> Vec<u8> {
    let options = ghostty_vt::terminal::Options { cols, rows, max_scrollback: 1000 };
    let mut terminal = ghostty_vt::Terminal::new(options).unwrap();
    terminal.vt_write(text);
    ghostty_vt::snapshot::encode(&terminal).unwrap().to_vec()
}

/// The inbox, the number of followers and the block's own follower, so a
/// fixture can check that drawing or selecting left registration alone.
pub(crate) fn test_terminal_registration(
    ws: &Workspace,
    block: &str,
) -> (u64, usize, Option<impl Eq + std::fmt::Debug + use<>>) {
    let follower = ws.terminals.follows(block).then(|| ws.terminals.test_follower(block).install());
    (ws.terminals.inbox_generation(), ws.terminals.installed_count(), follower)
}

pub(crate) fn pin_test_quick_tab(ws: &mut Workspace) {
    ws.role = WorkspaceRole::Quick;
    ws.surface.selected_tab = Some(ws.main_tab_id().unwrap().to_owned());
}

pub(crate) fn focused_pane_view(flavor: &str) -> Value {
    let mut block = json!({"block_id":"b1", "flavor":flavor});
    if flavor == session::SHELL_FLAVOR || flavor.starts_with(session::TERMINAL_CREATOR) {
        block["ui"] = json!(["terminal"]);
    }
    json!({"active_window_id":"w1", "windows":[{
        "window_id":"w1", "focused_block_id":"b1",
        "layers":[{"blocks":[block]}],
    }]})
}

#[::core::prelude::v1::test]
fn escape_leaves_a_nonexclusive_mode_before_copy_mode() {
    with_activity_workspace("escape_leaves_a_nonexclusive_mode_before_copy_mode", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                enter_scrolled_copy_mode(ws, window, cx);
                ws.take_keymap(&json!({"modes": [{"name": "nav"}]}));
                ws.key_state.enter("nav", false);

                let key = KeyDownEvent {
                    keystroke: Keystroke::parse("escape").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                ws.on_key_down(&key, window, cx);
                assert!(ws.key_state.modes.is_empty());
                assert!(ws.surface.copy.is_some());

                ws.on_key_down(&key, window, cx);
                assert!(ws.surface.copy.is_none());
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn paste_during_a_copy_mode_character_find_returns_to_live_output() {
    assert_copy_mode_input(
        "paste_during_a_copy_mode_character_find_returns_to_live_output",
        "block.method",
        json!({"block_id": "b1", "method": "write", "args": {"data": "paste once"}}),
        Some("paste once"),
        |ws, window, cx| {
            ws.on_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("f").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
            assert!(ws.surface.copy.as_ref().unwrap().awaiting_find_char());
            ws.on_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("ctrl-shift-v").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
        },
    );
}

#[::core::prelude::v1::test]
fn local_send_key_leaves_copy_mode_and_returns_to_live_output() {
    let key = rex_core::keys::RexKey::typed('j');
    assert_copy_mode_input(
        "local_send_key_leaves_copy_mode_and_returns_to_live_output",
        "client.key",
        json!({"key": key.to_json()}),
        None,
        |ws, window, cx| ws.command_in(Command::SendKey(key), window, cx),
    );
}

#[::core::prelude::v1::test]
fn remote_send_key_leaves_copy_mode_and_returns_to_live_output() {
    let key = rex_core::keys::RexKey::typed('j');
    assert_copy_mode_input(
        "remote_send_key_leaves_copy_mode_and_returns_to_live_output",
        "client.key",
        json!({"block_id": "b1", "key": key.to_json()}),
        None,
        |ws, window, cx| {
            let plan = crate::remote::Plan::Command { command: Command::SendKey(key), block: Some("b1".into()) };
            ws.perform(plan, window, cx).unwrap();
        },
    );
}

pub(crate) async fn test_control_peer() -> (Control, mpsc::UnboundedReceiver<control::Event>, TestPeer) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    connect_test_peer(&listener).await
}

pub(crate) use super::open_target::tests::{fixture_with_revision as with_terminal_forward_fixture, show_link_prompt};

pub(crate) type TestPeer = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

/// Install a terminal peer for tests of the transport, without changing the root's endpoint
/// or installing the attachment gate needed to process Back.
pub(crate) fn install_test_terminal_peer(ws: &mut Workspace) -> (tokio::runtime::Runtime, TestPeer) {
    let (rt, _, peer) = install_test_terminal_peer_with_report(ws, |err| panic!("{err}"));
    (rt, peer)
}

pub(crate) fn install_ordered_test_terminal_peer(ws: &mut Workspace) -> (tokio::runtime::Runtime, TestPeer) {
    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
    start_ordered_worker(ws, &rt);
    (rt, peer)
}

pub(crate) struct TestOrderedQueue(super::ordered_queue::OrderedRx);

impl TestOrderedQueue {
    pub(crate) fn take_close(
        &mut self,
    ) -> Option<(&'static str, serde_json::Value, rex_core::session::close::UndoHold)> {
        match self.0.try_recv() {
            Ok(super::ordered_queue::Ordered::Close(close, _)) => {
                let (method, payload) = close.test_request();
                Some((method, payload.clone(), close.test_hold()))
            }
            Ok(_) => panic!("expected a close request"),
            Err(_) => None,
        }
    }

    pub(crate) fn is_empty(&mut self) -> bool {
        self.0.try_recv().is_err()
    }
}

pub(crate) fn install_test_ordered_queue(ws: &mut Workspace) -> TestOrderedQueue {
    let (tx, rx) = super::ordered_queue::channel();
    ws.ordered_tx = Some(tx);
    TestOrderedQueue(rx)
}

pub(super) fn start_ordered_worker(ws: &mut Workspace, rt: &tokio::runtime::Runtime) -> mpsc::UnboundedReceiver<Msg> {
    let (tx, rx) = super::ordered_queue::channel();
    ws.ordered_tx = Some(tx);
    let (reply, replies) = mpsc::unbounded_channel();
    rt.spawn(super::ordered_queue::run_ordered(
        rx,
        ws.installed_control().unwrap().clone(),
        ws.attachments.clone().unwrap(),
        reply,
        ws.incarnation(),
    ));
    replies
}

pub(crate) fn install_test_terminal_peer_with_short_reply_deadline(
    ws: &mut Workspace,
) -> (tokio::runtime::Runtime, TestPeer) {
    let (rt, _, peer) = install_test_terminal_peer_using(ws, Control::with_short_reply_deadline, |err| panic!("{err}"));
    (rt, peer)
}

pub(crate) fn install_test_terminal_peer_with_report(
    ws: &mut Workspace,
    report: impl Fn(String) + Send + Sync + 'static,
) -> (tokio::runtime::Runtime, tokio::net::TcpListener, TestPeer) {
    install_test_terminal_peer_using(ws, |ctl| ctl, report)
}

fn install_test_terminal_peer_using(
    ws: &mut Workspace,
    prepare: impl FnOnce(Control) -> Control,
    report: impl Fn(String) + Send + Sync + 'static,
) -> (tokio::runtime::Runtime, tokio::net::TcpListener, TestPeer) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let listener = rt.block_on(async { tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap() });
    let (ctl, _, peer) = rt.block_on(connect_test_peer(&listener));
    let ctl = prepare(ctl);
    install_test_terminal_control(ws, ctl, rt.handle().clone(), report);
    (rt, listener, peer)
}

/// Seed a control and shown view for terminal tests that don't need an attachment lease.
pub(crate) fn install_test_terminal_control(
    ws: &mut Workspace,
    ctl: Control,
    rt: Handle,
    report: impl Fn(String) + Send + Sync + 'static,
) {
    bootstrap_test_display(ws, "fixture", ctl.connection());
    show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
    mark_test_attached(ws);
    install_test_control(ws, ctl, rt, report);
}

/// Reinstall the installed control on the same root as a new installation at the epoch it
/// already accepted. A new control numbers its first socket like the one it replaced, so only
/// the incarnation tells the two installations apart. The shown session and view are kept,
/// and the socket stays live, so a reply already requested on it still arrives.
pub(crate) fn reinstall_test_control_at_accepted_epoch(ws: &mut Workspace) {
    let ctl = ws.installed_control().expect("a control to reinstall").clone();
    assert_eq!(ctl.connection(), ws.accepted_epoch(), "the reinstall must collide with the accepted epoch");
    let rt = ws.rt.clone();
    install_test_control(ws, ctl, rt, |error| panic!("{error}"));
}

fn install_test_control(ws: &mut Workspace, ctl: Control, rt: Handle, report: impl Fn(String) + Send + Sync + 'static) {
    bootstrap_test_control(ws, ctl.clone(), ctl.connection());
    ws.rt = rt;
    ws.input = Some(TerminalInput::new(ctl, ws.rt.clone(), report));
}

/// Show the root as attached, as a finished bootstrap does, without running one.
pub(crate) fn mark_test_attached(ws: &mut Workspace) {
    ws.control_state.attached();
}

/// Hold the root on a paused or disconnected host with no session to resume.
pub(crate) fn hold_test_root(ws: &mut Workspace, paused: bool, host_name: &str) {
    if paused {
        ws.control_state.pause(host_name.into(), None);
    } else {
        ws.control_state.disconnect_here(host_name.into(), None);
    }
}

/// Install `ctl` as a new installation whose bootstrap accepted `connection`, without the
/// bootstrap's requests, input, lease or view.
pub(crate) fn bootstrap_test_control(ws: &mut Workspace, ctl: Control, connection: u64) {
    let bootstrap = ws.control_state.begin_bootstrap(connection);
    ws.control_state.install(bootstrap, ctl);
}

/// Like [`bootstrap_test_control`], as the `incarnation`th installation, for fixtures that pin
/// control IDs. Installations only move forward, so a fixture that needs another installation
/// passes the next number.
pub(crate) fn bootstrap_test_control_as(ws: &mut Workspace, incarnation: u64, ctl: Control, connection: u64) {
    assert!(ws.incarnation() < incarnation, "the installed control is already the {incarnation}th installation");
    while ws.incarnation() + 1 < incarnation {
        let _ = ws.control_state.begin_bootstrap(connection);
    }
    bootstrap_test_control(ws, ctl, connection);
    assert_eq!(ws.incarnation(), incarnation);
}

/// Accept a resumed Back for the socket after the live one, which keeps answering. Work bound to
/// the live socket then belongs to an earlier accepted epoch of the same installation.
pub(crate) fn accept_test_later_handshake(ws: &mut Workspace) {
    ws.control_state.replay_test_back(true);
}

/// Seed a completed bootstrap so the workspace can process Back without running bootstrap RPCs.
pub(super) fn bootstrap_test_terminal_peer(
    ws: &mut Workspace,
) -> (tokio::runtime::Runtime, tokio::net::TcpListener, TestPeer) {
    let peer = install_test_terminal_peer_with_report(ws, |error| panic!("{error}"));
    let ctl = ws.installed_control().unwrap().clone();
    ws.attachments = Some(Attachments::new(ctl, ws.accepted_epoch(), ws.shown_id().to_owned()));
    peer
}

/// Sample either an observed Back alone or Back followed by direct recovery.
/// Fixtures testing Back effects deliver the real event instead.
pub(crate) fn accept_test_terminal_generation(ws: &mut Workspace, attached: bool) {
    let connection = ws.installed_control().unwrap().connection();
    match ws.control_state.observe_back(connection, true) {
        Back::Accepted { admitted, .. } => {
            ws.control_state.accept_back(admitted);
        }
        Back::Duplicate => {}
        Back::Skipped => panic!("the installed socket must be live"),
    }
    if attached {
        assert_eq!(
            ws.displayed.recover_current(connection, false, ShownLease::Confirmed, true),
            Ok(RecoveredDisplay::Attached),
        );
    }
}

/// Seed the displayed half of a bootstrap without launching its work. Pass zero when
/// the fixture is waiting for direct proof on its first socket.
pub(crate) fn bootstrap_test_display(ws: &mut Workspace, session: &str, direct_epoch: u64) {
    let landing = ws.displayed.begin_bootstrap(session.into(), direct_epoch);
    ws.displayed.finish_bootstrap(landing, || {});
}

/// Switch the shown identity for a fixture that only checks the new destination.
pub(crate) fn show_test_session(ws: &mut Workspace, session: &str) {
    let epoch = ws.last_direct_epoch();
    let landing = ws.displayed.begin_switch(session.into(), epoch).unwrap();
    let shown = ws.displayed.show_switch(landing);
    let confirmed = ws.displayed.confirm_switch(shown, epoch);
    ws.displayed.finish_switch(confirmed);
}

pub(crate) fn install_title_card_test_peer(
    ws: &mut Workspace,
    rt: &tokio::runtime::Runtime,
    snapshot: Value,
    pane_drag: bool,
    cx: &mut Context<Workspace>,
) -> impl FnMut() -> bool + use<> {
    let (ctl, _, mut peer) = rt.block_on(test_control_peer());
    let connection = ctl.connection();
    bootstrap_test_display(ws, "s", connection);
    mark_test_attached(ws);
    bootstrap_test_control(ws, ctl, connection);
    if pane_drag {
        ws.pane_drop_methods =
            Some(super::tiled_drag::protocol::MethodCache::test_methods(ws.incarnation(), connection));
    }
    let (tx, mut ordered) = super::ordered_queue::channel();
    ws.ordered_tx = Some(tx);
    show_test_snapshot(ws, snapshot);

    let (tx, mut msgs) = mpsc::unbounded_channel();
    let original = std::mem::replace(&mut ws.msg_tx, tx);
    if !pane_drag {
        ws.fetch_pane_drop_methods();
        let msg = rt.block_on(async {
            let req = drag_resize::request_method(&mut peer, "help.all").await;
            drag_resize::reply(&mut peer, req["id"].clone(), json!({"methods":[{"name":"session.view"}]})).await;
            tokio::time::timeout(Duration::from_secs(5), msgs.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(msg, Msg::PaneDrop(_)));
        ws.on_msg(msg, cx);
    }
    ws.reset_pane_hosts(Some(connection));
    ws.observe_pane_hosts();
    let msg = rt.block_on(async {
        let req = drag_resize::request_method(&mut peer, "hosts.list").await;
        drag_resize::reply(&mut peer, req["id"].clone(), json!({"hosts":[{"id":"lab-remote","label":"Lab Beta"}]}))
            .await;
        tokio::time::timeout(Duration::from_secs(5), msgs.recv()).await.unwrap().unwrap()
    });
    ws.msg_tx = original;
    assert!(matches!(msg, Msg::PaneHosts(_)));
    ws.on_msg(msg, cx);
    move || {
        let _keep_connected = &peer;
        while let Ok(job) = ordered.try_recv() {
            if matches!(job, super::Ordered::PaneDrop(_)) {
                return true;
            }
        }
        false
    }
}

/// Delivers text as an input method does, with no key press before it.
pub(crate) fn send_ime_text(window: AnyWindowHandle, text: &str, commit: bool, cx: &mut App) {
    fn send<V: EntityInputHandler + Render>(window: WindowHandle<V>, text: &str, commit: bool, cx: &mut App) {
        let sent = window.update(cx, |view, window, cx| match commit {
            true => view.replace_text_in_range(None, text, window, cx),
            false => view.replace_and_mark_text_in_range(None, text, None, window, cx),
        });
        sent.unwrap();
    }
    match window.downcast::<Workspace>() {
        Some(main) => send(main, text, commit, cx),
        None => send(window.downcast::<super::presenter_window::PresenterWindow>().unwrap(), text, commit, cx),
    }
}

/// Admit a synthetic snapshot without launching followers or other view effects.
pub(crate) fn show_test_snapshot(ws: &mut Workspace, snapshot: Value) {
    let admitted = ws.displayed.admit(snapshot, &ws.sidebar_state).expect("fixture view must be admissible");
    ws.displayed.install(admitted, |_| {});
    ws.reconcile_size_presenters();
}

/// Land a test switch (or a same-ID restore) without running a switch RPC transaction.
pub(crate) fn install_test_switch(ws: &mut Workspace, id: &str, snapshot: Value, cx: &mut Context<Workspace>) -> bool {
    ws.install_switched_view(id.into(), snapshot, cx).unwrap().1
}

/// Deliver destruction without replacing the last shown snapshot.
pub(crate) fn destroy_test_shown(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    ws.on_event(
        control::Event::Server {
            connection: ws.accepted_epoch(),
            seq: 1,
            event: json!({"type":"session_destroyed", "payload":{"session_id":ws.shown_id()}}),
            received_at: Instant::now(),
        },
        window,
        cx,
    );
}

#[::core::prelude::v1::test]
fn keep_session_shows_the_empty_stage_after_the_last_program_exits() {
    with_test_workspace(
        module_path!(),
        "keep_session_shows_the_empty_stage_after_the_last_program_exits",
        |ws, app| {
            ws.update(app, |ws, window, cx| {
                let original_permit = ws.implicit_end.clone();
                let mut settings = ws.settings.clone();
                settings.last_tab_closing = crate::settings::LastTabClosing::KeepSession;
                ws.apply_settings_from_window(settings, window, cx);
                bootstrap_test_display(ws, "lab", 0);
                show_test_snapshot(
                    ws,
                    json!({
                        "session_id":"lab", "revision":5, "windows":[{"window_id":"tab", "layers":[
                            {"blocks":[{"block_id":"pane"}]}
                        ]}]
                    }),
                );
                let now = Instant::now();
                ws.ends.typed("pane", now);
                ws.on_block_event(1, &json!({"name":"child_exited", "block_id":"pane"}), (0, now, window), cx);
                // Rex can omit `windows` when the session has no tabs.
                let empty = json!({"session_id":"lab", "revision":6});
                let previous = ws.snapshot().raw().clone();
                assert_eq!(ws.ends.cleanup_revision(&original_permit, "lab", &empty, &previous, now), None);
                assert!(ws.apply_view(empty));
                assert!(ws.shows_empty_session());
                assert!(ws.needs_session_close_confirmation("lab"));
            })
            .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_child_exited_event_keeps_its_error_until_the_next_exit() {
    with_test_workspace(module_path!(), "a_child_exited_event_keeps_its_error_until_the_next_exit", |ws, app| {
        ws.update(app, |ws, window, cx| {
            show_test_session(ws, "lab");
            let exited = |payload: Value| json!({"name":"child_exited", "block_id":"pane", "payload":payload});
            let signal = exited(json!({"exit_code": -1, "error": "signal: terminated"}));
            ws.on_block_event(1, &signal, (0, Instant::now(), window), cx);
            assert_eq!(ws.terminals.exit_error("pane"), Some("signal: terminated"));
            ws.on_block_event(2, &exited(json!({"exit_code": 0})), (0, Instant::now(), window), cx);
            assert_eq!(ws.terminals.exit_error("pane"), None);
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_signal_belongs_to_the_program_that_reported_it() {
    with_test_workspace(module_path!(), "a_signal_belongs_to_the_program_that_reported_it", |ws, app| {
        ws.update(app, |ws, window, cx| {
            show_test_session(ws, "lab");
            let event = |name, payload: Value| json!({"name":name, "block_id":"pane", "payload":payload});
            let signal = event("child_exited", json!({"exit_code": -1, "error": "signal: terminated"}));
            let started = |pid| event("process_changed", json!({"foreground": {"pid": pid, "name": "sh"}}));
            let text = |ws: &Workspace, code| ws.pane_note("pane", Some(code)).map(|n| n.text);
            let mut seq = 0;
            let mut send =
                |ws: &mut Workspace, ev: &Value, window: &mut gpui_kit::Window, cx: &mut Context<Workspace>| {
                    seq += 1;
                    ws.on_block_event(seq, ev, (0, Instant::now(), window), cx);
                };

            // The stream's exit record arrives before the control event.
            assert_eq!(text(ws, -1).as_deref(), Some("Exited -1"));
            send(ws, &signal, window, cx);
            assert_eq!(text(ws, -1).as_deref(), Some("Terminated"));

            // A foreground process reported after the exit drops the signal.
            send(ws, &started(41), window, cx);
            assert_eq!(ws.terminals.exit_error("pane"), None);
            assert_eq!(text(ws, -1).as_deref(), Some("Exited -1"));

            // The control event arrives first, then the stream's code.
            send(ws, &signal, window, cx);
            assert_eq!(text(ws, -1).as_deref(), Some("Terminated"));

            // The next program's clean exit reaches the stream before its own
            // event, and before anything says it started: it still reads Exited.
            assert_eq!(text(ws, 0).as_deref(), Some("Exited"));
            send(ws, &started(42), window, cx);
            assert_eq!(text(ws, 0).as_deref(), Some("Exited"));
            send(ws, &event("child_exited", json!({"exit_code": 0})), window, cx);
            assert_eq!(text(ws, 0).as_deref(), Some("Exited"));
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_shell_command_exit_invalidates_the_open_anything_picker() {
    use crate::{activity::TabMark, palette::Mode, shell_roles::ShellRole};

    with_test_workspace(module_path!(), "a_shell_command_exit_invalidates_the_open_anything_picker", |ws, app| {
        ws.update(app, |ws, window, cx| {
            let process = |pid, name| json!({"foreground":{"pid":pid,"name":name}});
            let event = |pid, name| json!({"name":"process_changed","block_id":"b","payload":process(pid, name)});
            show_test_session(ws, "sample");
            ws.activity.load_front("sample", "b", &process(11, "sleep"), 2);
            assert_eq!(ws.activity.tab_mark("b"), Some(TabMark::Shell(ShellRole::Sleep)));
            ws.open_palette(Mode::Anything, window, cx);
            ws.palette.as_mut().unwrap().stale = false;

            ws.on_block_event(1, &event(10, "sh"), (1, Instant::now(), window), cx);
            assert!(!ws.palette.as_ref().unwrap().stale, "an older sample leaves the picker alone");
            ws.on_block_event(3, &event(10, "sh"), (1, Instant::now(), window), cx);
            assert!(ws.palette.as_ref().unwrap().stale);
            assert_eq!(ws.activity.tab_mark("b"), None);
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn owned_status_changes_refresh_shell_icons_in_anything() {
    use crate::{activity::TabMark, palette::Mode, shell_roles::ShellRole};
    use rex_core::program::Program;

    with_test_workspace(module_path!(), "owned_status_changes_refresh_shell_icons_in_anything", |ws, app| {
        ws.update(app, |ws, window, cx| {
            show_test_session(ws, "sample");
            ws.open_palette(Mode::Anything, window, cx);
            let owner = json!({"pid": 11, "name": "sleep"});
            for (session, block) in [("sample", "shown"), ("other", "cached")] {
                ws.activity.load_front(session, block, &json!({"foreground": owner}), 1);
                let shell = Some(TabMark::Shell(ShellRole::Sleep));
                assert_eq!(ws.activity.tab_mark(block), shell);
                for (seq, name, fields, expected) in [
                    (
                        2,
                        "program_status_changed",
                        json!({"id":"","record":{"state":"idle","app":"goose","owner":owner},"reason":"report"}),
                        Some(TabMark::Known(Program::Goose)),
                    ),
                    (3, "program_status_removed", json!({"ids":[""],"reason":"clear"}), shell),
                ] {
                    ws.palette.as_mut().unwrap().stale = false;
                    let event = json!({"name":name,"block_id":block,"payload":fields});
                    if session == ws.shown_id() {
                        ws.on_block_event(seq, &event, (1, Instant::now(), window), cx);
                    } else {
                        ws.on_other_session_event(seq, session, &json!({"type":"block_event","payload":event}), cx);
                    }
                    assert!(ws.palette.as_ref().unwrap().stale);
                    assert_eq!(ws.activity.tab_mark(block), expected);
                }
            }
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_live_socket_is_neither_an_observed_back_nor_direct_attachment() {
    with_test_workspace(
        module_path!(),
        "a_live_socket_is_neither_an_observed_back_nor_direct_attachment",
        |ws, app| {
            let (rt, listener, peer, ctl, shown) = ws
                .update(app, |ws, _, _| {
                    assert_eq!(ws.endpoint(), "activity-test");
                    assert!(ws.installed_control().is_none() && !ws.is_connected());
                    assert!(ws.shown_id().is_empty() && ws.snapshot().raw().is_null());
                    let (rt, listener, peer) = install_test_terminal_peer_with_report(ws, |error| panic!("{error}"));
                    assert_eq!(ws.shown_id(), "fixture");
                    assert!(ws.snapshot().session_id().is_none(), "fixture snapshot omits session_id");
                    assert_eq!(ws.path_browser_connection("fixture", "b1").unwrap().generation, 1);
                    (rt, listener, peer, ws.installed_control().unwrap().clone(), ws.snapshot().raw().clone())
                })
                .unwrap();
            drop(peer);
            let _replacement = rt.block_on(reconnect_test_peer(&listener, &ctl, false));
            ws.update(app, |ws, window, cx| {
                assert!(ws.is_connected());
                assert_eq!(ctl.connection(), 2);
                assert_eq!(ws.accepted_epoch(), 1);
                assert_eq!(ws.last_direct_epoch(), 1);
                assert_eq!(ws.snapshot().raw(), &shown);
                assert_eq!(ws.forward_connection(), None);
                assert_eq!(ws.current_control_revision(), None);
                assert_eq!(ws.path_browser_connection("fixture", "b1"), None);

                accept_test_terminal_generation(ws, false);
                assert_eq!(ws.forward_connection(), Some(2));
                assert_eq!(ws.last_direct_epoch(), 1);
                assert_eq!(ws.snapshot().raw(), &shown);
                assert_eq!(ws.path_browser_connection("fixture", "b1"), None);

                accept_test_terminal_generation(ws, true);
                assert_eq!(ws.path_browser_connection("fixture", "b1").unwrap().generation, 2);
                assert_eq!(ws.snapshot().raw(), &shown, "direct evidence does not replace the painted snapshot");

                let switched = json!({"revision":9, "windows":[]});
                assert!(install_test_switch(ws, "other-fixture", switched.clone(), cx));
                assert_eq!(ws.shown_id(), "other-fixture");
                assert_eq!(ws.snapshot().raw(), &switched);
                destroy_test_shown(ws, window, cx);
                assert!(ws.was_destroyed());
                assert_eq!(ws.shown_id(), "other-fixture");
                assert_eq!(ws.snapshot().raw(), &switched, "destroy does not erase the painted snapshot");
                ws.displayed.begin_same_id_attach("other-fixture", ws.accepted_epoch());
                assert!(install_test_switch(ws, "other-fixture", switched, cx));
                assert!(!ws.was_destroyed(), "a same-ID restore clears destruction");
            })
            .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_same_epoch_reinstall_changes_only_the_incarnation() {
    with_test_workspace(module_path!(), "a_same_epoch_reinstall_changes_only_the_incarnation", |ws, app| {
        let _peer = ws
            .update(app, |ws, _, _| {
                let peer = install_test_terminal_peer_with_report(ws, |error| panic!("{error}"));
                let (incarnation, epoch, shown) = (ws.incarnation(), ws.accepted_epoch(), ws.snapshot().raw().clone());
                reinstall_test_control_at_accepted_epoch(ws);
                assert_eq!(ws.incarnation(), incarnation + 1);
                assert_eq!((ws.accepted_epoch(), ws.last_direct_epoch()), (epoch, epoch));
                assert!(ws.current_control(epoch));
                assert_eq!(ws.shown_id(), "fixture");
                assert_eq!(ws.snapshot().raw(), &shown);
                peer
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn skipped_back_preserves_continuity_only_for_a_resumed_client() {
    with_test_workspace(module_path!(), "skipped_back_preserves_continuity_only_for_a_resumed_client", |ws, app| {
        for middle_resumed in [false, true] {
            let (rt, listener, peer, ctl) = ws
                .update(app, |ws, _, _| {
                    let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                    (rt, listener, peer, ws.installed_control().unwrap().clone())
                })
                .unwrap();
            drop(peer);
            let middle = rt.block_on(reconnect_test_peer(&listener, &ctl, middle_resumed));
            assert_eq!(ctl.connection(), 2);
            drop(middle);
            let _live = rt.block_on(reconnect_test_peer(&listener, &ctl, true));
            assert_eq!(ctl.connection(), 3);

            ws.update(app, |ws, window, cx| {
                let view = json!({"session_id":"fixture", "revision":7, "windows":[]});
                assert!(ws.apply_view(view.clone()));
                let before = ws.terminals.inbox_generation();
                for (connection, resumed, accepted) in [(2, middle_resumed, false), (3, true, true), (3, true, false)] {
                    let progress = ws.view_progress();
                    ws.on_event(control::Event::Back { connection, resumed }, window, cx);
                    let skipped = connection == 2;
                    assert_eq!(ws.accepted_epoch(), if skipped { 1 } else { 3 });
                    assert_eq!(ws.last_direct_epoch(), 1);
                    assert_eq!(ws.shown_id(), "fixture");
                    assert_eq!(ws.snapshot().raw(), &view);
                    let expected_revision = if skipped || middle_resumed { 7 } else { 0 };
                    assert_eq!(ws.view_floor(), expected_revision);
                    assert_eq!(ws.terminals.inbox_generation(), before + u64::from(!skipped && !middle_resumed));
                    let current_progress = ws.view_progress();
                    assert_eq!(progress.same_channel(&current_progress), !accepted);
                    assert_eq!(*current_progress.borrow(), expected_revision);
                }
            })
            .unwrap();
            ctl.close();
        }
    });
}

#[::core::prelude::v1::test]
fn displayed_view_admission_does_not_follow_a_lease_or_an_announcement() {
    with_test_workspace(
        module_path!(),
        "displayed_view_admission_does_not_follow_a_lease_or_an_announcement",
        |ws, app| {
            ws.update(app, |ws, _, cx| {
                assert!(install_test_switch(ws, "shown", json!({"revision":4,"windows":[]}), cx));
                assert_eq!(ws.last_direct_epoch(), 0);
                let progress = ws.view_progress();
                ws.sidebar_state.note_tab_transfer("shown", 5);
                ws.displayed.announce("shown", 7);
                for (id, revision, installed) in [
                    (Some("other"), 9, false),
                    (None, 4, false),
                    (None, 5, true),
                    (Some("shown"), 5, true),
                    (Some("shown"), 3, false),
                ] {
                    let mut view = json!({"revision":revision,"windows":[]});
                    if let Some(id) = id {
                        view["session_id"] = json!(id);
                    }
                    let before = ws.snapshot().raw().clone();
                    assert_eq!(ws.apply_view(json!({"view":view})), installed, "{id:?} at {revision}");
                    assert_eq!(ws.snapshot().raw(), if installed { &view } else { &before });
                    assert_eq!(ws.shown_id(), "shown");
                    assert_eq!(*progress.borrow(), ws.view_floor());
                    assert!(ws.announced_after("shown", ws.view_floor()));
                }
            })
            .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn switch_keeps_old_pixels_on_rejection_but_changes_identity_and_progress_as_before() {
    with_test_workspace(
        module_path!(),
        "switch_keeps_old_pixels_on_rejection_but_changes_identity_and_progress_as_before",
        |ws, app| {
            ws.update(app, |ws, _, cx| {
                let old = json!({"session_id":"shown","revision":4,"windows":[]});
                assert!(install_test_switch(ws, "shown", old.clone(), cx));
                let progress = ws.view_progress();
                let wrong = json!({"session_id":"wrong","revision":9,"windows":[]});
                assert!(!install_test_switch(ws, "shown", wrong.clone(), cx));
                assert!(progress.same_channel(&ws.view_progress()));
                assert_eq!(*progress.borrow(), 4);
                assert_eq!(ws.view_floor(), 0);
                assert_eq!(ws.snapshot().raw(), &old);
                assert!(!install_test_switch(ws, "destination", wrong, cx));
                let destination_progress = ws.view_progress();
                assert!(!progress.same_channel(&destination_progress));
                assert_eq!(*destination_progress.borrow(), 0);
                assert_eq!(ws.shown_id(), "destination");
                assert_eq!(ws.snapshot().raw(), &old);
                assert!(ws.apply_view(json!({"session_id":"destination","revision":1,"windows":[]})));
                assert_eq!(*destination_progress.borrow(), 1);
            })
            .unwrap();
        },
    );
}

/// Sockets to open (wire resumed), Backs to deliver, and the expected accepted epoch, whether
/// the view floor survives, and whether the inbox rotates.
type BackStep<'a> = (&'a [bool], &'a [(u64, bool)], u64, bool, bool);

#[::core::prelude::v1::test]
fn only_a_back_on_the_installed_socket_moves_the_accepted_epoch() {
    with_test_workspace(module_path!(), "only_a_back_on_the_installed_socket_moves_the_accepted_epoch", |ws, app| {
        for middle_resumed in [true, false] {
            let (rt, listener, peer, ctl, incarnation) = ws
                .update(app, |ws, _, _| {
                    let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                    (rt, listener, peer, ws.installed_control().unwrap().clone(), ws.incarnation())
                })
                .unwrap();
            let mut peer = Some(peer);
            let mut revision = 6;
            let mut generation = ws.update(app, |ws, _, _| ws.terminals.inbox_generation()).unwrap();
            let steps: [BackStep<'_>; 5] = [
                (&[true], &[(2, true)], 2, true, false),
                (&[false], &[(3, false)], 3, false, true),
                (&[middle_resumed, true], &[(4, middle_resumed)], 3, true, false),
                (&[], &[(5, true)], 5, middle_resumed, !middle_resumed),
                (&[], &[(5, true)], 5, true, false),
            ];
            for (step, (sockets, backs, accepted, keeps_floor, rotates)) in steps.into_iter().enumerate() {
                for &resumed in sockets {
                    drop(peer.take());
                    peer = Some(rt.block_on(reconnect_test_peer(&listener, &ctl, resumed)));
                }
                ws.update(app, |ws, window, cx| {
                    revision += 1;
                    assert!(ws.apply_view(json!({"session_id":"fixture", "revision":revision, "windows":[]})));
                    let live = ctl.connection();
                    assert!(ws.is_connected(), "step {step}");
                    if ws.accepted_epoch() != live {
                        assert!(!ws.current_control(live) && !ws.current_control(ws.accepted_epoch()), "step {step}");
                        assert_eq!(ws.current_control_revision(), None, "step {step}: an unaccepted socket");
                        assert_eq!(ws.forward_connection(), None, "step {step}");
                    }
                    let (progress, before) = (ws.view_progress(), ws.accepted_epoch());
                    for &(connection, resumed) in backs {
                        ws.on_event(control::Event::Back { connection, resumed }, window, cx);
                    }
                    assert_eq!(ws.accepted_epoch(), accepted, "step {step}");
                    assert_eq!(ws.incarnation(), incarnation, "step {step}: Back is not an installation");
                    assert_eq!(ws.last_direct_epoch(), 1, "step {step}");
                    assert_eq!(ws.view_floor(), if keeps_floor { revision } else { 0 }, "step {step}");
                    assert_eq!(ws.terminals.inbox_generation(), generation + u64::from(rotates), "step {step}");
                    generation = ws.terminals.inbox_generation();
                    assert_eq!(progress.same_channel(&ws.view_progress()), before == accepted, "step {step}");
                    if ws.accepted_epoch() == live {
                        let pinned = ctl.connection_info().map(|info| info.revision);
                        assert!(pinned.is_some() && ws.current_control_revision() == pinned, "step {step}");
                        assert_eq!(ws.forward_connection(), Some(live), "step {step}");
                    }
                })
                .unwrap();
            }
            // A fresh Back seen while the socket is down is skipped but still ends continuity.
            drop(peer.take());
            rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while ctl.is_up() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
            });
            ws.update(app, |ws, window, cx| {
                assert!(!ws.is_connected());
                revision += 1;
                assert!(ws.apply_view(json!({"session_id":"fixture", "revision":revision, "windows":[]})));
                ws.on_event(control::Event::Back { connection: 6, resumed: false }, window, cx);
                assert_eq!((ws.accepted_epoch(), ws.view_floor()), (5, revision));
            })
            .unwrap();
            let _live = rt.block_on(reconnect_test_peer(&listener, &ctl, true));
            assert_eq!(ctl.connection(), 6);
            ws.update(app, |ws, window, cx| {
                ws.on_event(control::Event::Back { connection: 6, resumed: true }, window, cx);
                assert_eq!((ws.accepted_epoch(), ws.view_floor(), ws.incarnation()), (6, 0, incarnation));
                assert_eq!(ws.terminals.inbox_generation(), generation + 1);
            })
            .unwrap();
            ctl.close();
        }
    });
}

#[::core::prelude::v1::test]
fn socket_loss_dismisses_a_loading_path_browser() {
    with_test_workspace(module_path!(), "socket_loss_dismisses_a_loading_path_browser", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                let (_rt, _peer) = install_test_terminal_peer(ws);
                ws.open_palette(crate::palette::Mode::Dirs(crate::dirs::Purpose::Insert), window, cx);
                let browser = ws.palette.as_ref().unwrap().browse.as_ref().unwrap();
                assert!(browser.start.is_empty() && browser.listing.is_none());
                ws.on_event(control::Event::Lost("fixture socket lost".into()), window, cx);
                assert!(ws.palette.is_none());
            })
            .unwrap();
    });
}

pub(super) async fn reconnect_test_peer(listener: &tokio::net::TcpListener, ctl: &Control, resumed: bool) -> TestPeer {
    let peer = accept_test_peer(listener, resumed).await;
    tokio::time::timeout(Duration::from_secs(5), ctl.wait_up()).await.unwrap();
    peer
}

pub(crate) fn deliver_test_event(
    ws: &mut Workspace,
    event: control::Event,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    ws.on_event(event, window, cx);
}

pub(crate) async fn connect_test_peer(
    listener: &tokio::net::TcpListener,
) -> (Control, mpsc::UnboundedReceiver<control::Event>, TestPeer) {
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (control, peer) = tokio::join!(Control::connect(&endpoint), accept_test_peer(listener, false));
    let (ctl, events) = control.unwrap();
    (ctl, events, peer)
}

pub(crate) async fn accept_test_peer(listener: &tokio::net::TcpListener, resumed: bool) -> TestPeer {
    accept_test_peer_with_revision(listener, resumed, rex_core::control::API_REVISION).await
}

pub(crate) async fn accept_test_peer_with_revision(
    listener: &tokio::net::TcpListener,
    resumed: bool,
    max_revision: u64,
) -> TestPeer {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (stream, _) = listener.accept().await.unwrap();
        accept_test_stream_with_revision(stream, resumed, 1_048_576, "fixture", max_revision).await
    })
    .await
    .expect("test control handshake")
}

pub(crate) async fn accept_test_stream<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    resumed: bool,
) -> tokio_tungstenite::WebSocketStream<S> {
    accept_test_stream_with_limit(stream, resumed, 1_048_576).await
}

pub(super) async fn accept_test_stream_with_limit<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    resumed: bool,
    max_message_bytes: usize,
) -> tokio_tungstenite::WebSocketStream<S> {
    accept_test_stream_as(stream, resumed, max_message_bytes, "fixture").await
}

pub(super) async fn accept_test_stream_as<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    resumed: bool,
    max_message_bytes: usize,
    client: &str,
) -> tokio_tungstenite::WebSocketStream<S> {
    accept_test_stream_with_revision(stream, resumed, max_message_bytes, client, rex_core::control::API_REVISION).await
}

async fn accept_test_stream_with_revision<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    resumed: bool,
    max_message_bytes: usize,
    client: &str,
    max_revision: u64,
) -> tokio_tungstenite::WebSocketStream<S> {
    use futures::{SinkExt, StreamExt};
    use rex_core::control::CONTROL_SUBPROTOCOL;
    use tokio_tungstenite::tungstenite::{
        Message,
        handshake::server::{Request, Response},
    };

    #[allow(clippy::result_large_err)]
    let mut socket = tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut response: Response| {
        response.headers_mut().insert("Sec-WebSocket-Protocol", CONTROL_SUBPROTOCOL.parse().unwrap());
        Ok(response)
    })
    .await
    .unwrap();
    let hello = socket.next().await.unwrap().unwrap().into_text().unwrap();
    let hello: Value = serde_json::from_str(&hello).unwrap();
    let revision = hello["api_revision"].as_u64().unwrap().min(max_revision);
    let welcome = json!({
        "type": "welcome", "protocol": CONTROL_SUBPROTOCOL,
        "api_revision": revision, "api_min_revision": revision, "api_server_revision": revision,
        "client": {"id": client, "reconnect_token": "fixture", "resumed": resumed},
        "limits": {"max_message_bytes": max_message_bytes},
    });
    socket.send(Message::text(welcome.to_string())).await.unwrap();
    socket
}

#[::core::prelude::v1::test]
fn terminal_key_release_follows_the_press() {
    check_terminal_key_tap("terminal_key_release_follows_the_press", Tap::Kitty);
}

#[::core::prelude::v1::test]
fn terminal_key_release_follows_a_mode_blocked_press_that_reaches_the_terminal() {
    check_terminal_key_tap("terminal_key_release_follows_a_mode_blocked_press_that_reaches_the_terminal", Tap::Blocked);
}

#[::core::prelude::v1::test]
fn terminal_key_release_is_dropped_with_its_press_behind_a_refused_write() {
    check_terminal_key_tap("terminal_key_release_is_dropped_with_its_press_behind_a_refused_write", Tap::Queued);
}

#[::core::prelude::v1::test]
fn terminal_key_release_after_a_dropped_press_is_not_sent() {
    check_terminal_key_tap("terminal_key_release_after_a_dropped_press_is_not_sent", Tap::Dropped);
}

#[::core::prelude::v1::test]
fn terminal_key_release_is_not_sent_without_report_events() {
    check_terminal_key_tap("terminal_key_release_is_not_sent_without_report_events", Tap::Legacy);
}

#[derive(PartialEq, Eq)]
enum Tap {
    Kitty,
    Blocked,
    Queued,
    Dropped,
    Legacy,
}

fn check_terminal_key_tap(name: &str, tap: Tap) {
    use futures::{SinkExt, StreamExt};
    use ghostty_vt::{Terminal, terminal::Options};
    use gpui_kit::KeyUpEvent;
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace(module_path!(), name, move |workspace, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
        let (report, mut reports) = mpsc::unbounded_channel();
        let refuse_write = matches!(tap, Tap::Queued | Tap::Dropped);
        let session = workspace
            .update(cx, |ws, window, cx| {
                bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                let shown = ws.shown_id().to_owned();
                bootstrap_test_display(ws, &shown, ctl.connection());
                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                mark_test_attached(ws);
                let input = TerminalInput::new(ctl.clone(), rt.handle().clone(), move |err| {
                    let _ = report.send(err);
                });
                if refuse_write {
                    input.write(ws.shown_id(), "b1", b"paste");
                }
                ws.input = Some(input);
                let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                if tap != Tap::Legacy {
                    terminal.vt_write(b"\x1b[>11u");
                }
                install_test_mirror(ws, "b1", Pane::for_terminal(terminal).unwrap());
                if tap == Tap::Blocked {
                    ws.take_keymap(&json!({"modes":[{"name":"nav", "blocked":[["a"]]}]}));
                    ws.key_state.enter("nav", false);
                }
                ws.surface.focus.focus(window, cx);
                ws.shown_id().to_owned()
            })
            .unwrap();
        cx.update_window(workspace.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            terminal_keys::TEST_DOWN.set(Some(38));
            assert!(window.dispatch_keystroke(Keystroke::parse("a").unwrap(), cx));
            terminal_keys::TEST_DOWN.set(None);
        })
        .unwrap();
        if tap == Tap::Blocked {
            workspace
                .update(cx, |ws, _, _| {
                    let map = ws.server_keymap.as_ref().unwrap();
                    assert_eq!(map.held(&ws.key_state, |_| false), crate::server_keymap::Outcome::Blocked);
                })
                .unwrap();
        }
        let up = |cx: &mut App| {
            cx.update_window(workspace.into(), |_, window, cx| {
                let up =
                    |key: &'static str| PlatformInput::KeyUp(KeyUpEvent { keystroke: Keystroke::parse(key).unwrap() });
                terminal_keys::TEST_UP.set(Some((56, Modifiers::default())));
                window.dispatch_event(up("b"), cx);
                terminal_keys::TEST_UP.set(Some((38, Modifiers { control: true, ..Modifiers::default() })));
                window.dispatch_event(up("a"), cx);
                window.dispatch_event(up("a"), cx);
                terminal_keys::TEST_UP.set(None);
            })
            .unwrap();
        };
        if tap != Tap::Dropped {
            up(cx);
        }
        rt.block_on(async {
            let limit = Duration::from_secs(2);
            let quiet = Duration::from_millis(100);
            let request = tokio::time::timeout(limit, peer.next()).await.unwrap().unwrap().unwrap();
            let request: Value = serde_json::from_str(&request.into_text().unwrap()).unwrap();
            if refuse_write {
                assert_eq!(request["method"], "block.method");
                assert_eq!(request["payload"]["args"]["data"], "paste");
                assert!(tokio::time::timeout(quiet, peer.next()).await.is_err(), "input overtook the write");
                let reply = json!({"type":"response", "id":request["id"], "seq":0,
                        "error":{"code":"busy", "message":"write refused"}});
                peer.send(Message::text(reply.to_string())).await.unwrap();
                let report = tokio::time::timeout(limit, reports.recv()).await.unwrap().unwrap();
                assert!(report.contains("write refused"), "{report}");
                if tap == Tap::Dropped {
                    up(cx);
                }
            } else {
                let press = rex_core::keys::RexKey::typed('a');
                assert_eq!(request["method"], "client.key");
                assert_eq!(request["payload"], json!({"session_id":session, "key":press.to_json()}));
                assert!(tokio::time::timeout(quiet, peer.next()).await.is_err(), "release preceded press acceptance");
                let reply = json!({"type":"response", "id":request["id"], "seq":0, "payload":{}});
                peer.send(Message::text(reply.to_string())).await.unwrap();
                if tap != Tap::Legacy {
                    let msg = tokio::time::timeout(limit, peer.next()).await.expect("no release at mock peer");
                    let release: Value = serde_json::from_str(&msg.unwrap().unwrap().into_text().unwrap()).unwrap();
                    let key = rex_core::keys::RexKey { action: "release", ctrl: true, text: String::new(), ..press };
                    assert_eq!(release["method"], "client.key");
                    assert_eq!(release["payload"], json!({"session_id":session, "key":key.to_json()}));
                }
            }
            assert!(tokio::time::timeout(quiet, peer.next()).await.is_err(), "unexpected extra terminal input");
            ctl.close();
        });
    });
}

mod key_release;
pub(crate) mod script_question_keys;
mod settings_button;

fn assert_copy_mode_input(
    name: &str,
    method: &'static str,
    mut payload: Value,
    clipboard: Option<&'static str>,
    send: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace_using(module_path!(), name, clipboard.is_some(), move |workspace, cx| {
        if let Some(text) = clipboard {
            cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
        }
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, peer) = rt.block_on(test_control_peer());
        workspace
            .update(cx, |ws, window, cx| {
                bootstrap_test_display(ws, "fixture", ctl.connection());
                payload["session_id"] = json!(ws.shown_id());
                bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                ws.input = Some(TerminalInput::new(ctl.clone(), rt.handle().clone(), |err| panic!("{err}")));
                enter_scrolled_copy_mode(ws, window, cx);
                send(ws, window, cx);
                assert!(ws.surface.copy.is_none());
                assert!(ws.terminals.get("b1").unwrap().pane.scrolled().is_none());
            })
            .unwrap();
        rt.block_on(async {
            let mut peer = peer;
            let request = tokio::time::timeout(Duration::from_secs(5), peer.next()).await.unwrap();
            let request: Value = serde_json::from_str(&request.unwrap().unwrap().into_text().unwrap()).unwrap();
            assert_eq!(request["method"], method);
            assert_eq!(request["payload"], payload);
            let reply = json!({"type": "response", "id": request["id"], "payload": {}});
            peer.send(Message::text(reply.to_string())).await.unwrap();
            assert!(tokio::time::timeout(Duration::from_millis(100), peer.next()).await.is_err());
            ctl.close();
        });
    });
}

fn enter_scrolled_copy_mode(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    use ghostty_vt::{Terminal, terminal::Options};

    show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
    terminal.vt_write(b"one\r\ntwo\r\nthree\r\nfour\r\nlive");
    let mut pane = Pane::for_terminal(terminal).unwrap();
    pane.scroll_to_top();
    install_test_mirror(ws, "b1", pane);
    ws.command_in(Command::CopyMode, window, cx);
    assert!(ws.surface.copy.is_some());
    assert!(ws.terminals.get("b1").unwrap().pane.scrolled().is_some());
}

#[::core::prelude::v1::test]
fn saving_a_shortcut_replaces_a_non_object_and_allows_the_next_save() {
    use crate::settings::Settings;

    with_test_workspace(
        module_path!(),
        "saving_a_shortcut_replaces_a_non_object_and_allows_the_next_save",
        |workspace, cx| {
            let path = Settings::settings_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, r#"{"shortcuts":"oops","future_setting":42}"#).unwrap();
            let read_raw = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap();

            workspace
                .update(cx, |ws, window, cx| {
                    let mut shortcuts = ws.settings.shortcuts.clone();
                    let entry = shortcuts.iter_mut().find(|entry| entry.id == "pane.float").unwrap();
                    entry.custom_keys = Some(vec!["Alt+F".to_owned()]);
                    ws.apply_shortcuts(shortcuts, window, cx);
                    let mut expected = json!({
                        "shortcuts": {"pane.float": "Alt+F"}, "future_setting": 42,
                        "inactive_content_opacity": 70, "inactive_surface_opacity": 70,
                    });
                    assert_eq!(read_raw(), expected);
                    assert_eq!(ws.settings.shortcuts, ws.settings_base.shortcuts);
                    assert!(!ws.toast.as_ref().is_some_and(|toast| toast.danger));

                    ws.command_in(Command::TextSize(Some(1.0)), window, cx);
                    expected["font_size"] = json!(15.0);
                    assert_eq!(read_raw(), expected);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn opacity_actions_apply_to_the_committed_values() {
    use crate::{actions::ClientActions, settings::Settings};

    with_test_workspace(module_path!(), "opacity_actions_apply_to_the_committed_values", |workspace, cx| {
        let path = Settings::settings_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"pane_fade":"content"}"#).unwrap();
        workspace
            .update(cx, |ws, window, cx| {
                ws.settings = Settings::load();
                ws.settings_base = ws.settings.clone();
                Settings::update_committed(|s| {
                    s.inactive_content_opacity = 80;
                    s.inactive_surface_opacity = 55;
                })
                .unwrap();

                let actions = ClientActions::new();
                let step = actions
                    .command("client.setting.interface.inactive_panes.content_opacity", Some(&json!({"increase": 1})))
                    .unwrap();
                ws.command_in(step, window, cx);
                let saved = Settings::read_committed().unwrap();
                assert_eq!((saved.inactive_content_opacity, saved.inactive_surface_opacity), (85, 55));
                assert_eq!(ws.settings, saved);

                ws.settings.inactive_surface_opacity = 100;
                ws.settings_base.inactive_surface_opacity = 100;
                let off = actions
                    .command("client.setting.interface.active_panes.fade", Some(&json!({"value": "off"})))
                    .unwrap();
                ws.command_in(off, window, cx);
                let saved = Settings::read_committed().unwrap();
                assert_eq!((saved.inactive_content_opacity, saved.inactive_surface_opacity), (100, 100));
                assert_eq!(ws.settings, saved);
            })
            .unwrap();
    });
}

fn assert_font_size_reconciled(
    name: &str,
    save: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    key: &'static str,
    value: serde_json::Value,
) {
    use crate::settings::Settings;

    with_test_workspace(module_path!(), name, move |workspace, cx| {
        let path = Settings::settings_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"future_setting":42}"#).unwrap();
        let read_raw = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap();
        workspace
            .update(cx, |ws, window, cx| {
                assert_eq!(ws.font_size.target(), 14.0);
                Settings::update_committed(|s| s.font_size = Some(24.0)).unwrap();
                save(ws, window, cx);
                assert_eq!(read_raw()["font_size"], json!(24.0));
                assert_eq!(ws.settings.font_size, Some(24.0));
                assert_eq!(ws.font_size.target(), 24.0);
                assert_eq!(ws.settings_base.font_size, Some(24.0));

                ws.command_in(Command::TextSize(Some(1.0)), window, cx);
                assert_eq!(ws.font_size.target(), 25.0);
                let raw = read_raw();
                assert_eq!(raw["font_size"], json!(25.0));
                assert_eq!(raw["future_setting"], json!(42));
                assert_eq!(raw[key], value);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn sidebar_width_save_adopts_the_merged_font_size_in_the_saving_window() {
    assert_font_size_reconciled(
        "sidebar_width_save_adopts_the_merged_font_size_in_the_saving_window",
        |ws, window, cx| {
            ws.settings.sidebar_width = 260.0;
            ws.save_settings(window, cx);
        },
        "sidebar_width",
        json!(260.0),
    );
}

#[::core::prelude::v1::test]
fn shortcut_save_adopts_the_merged_font_size_in_the_saving_window() {
    assert_font_size_reconciled(
        "shortcut_save_adopts_the_merged_font_size_in_the_saving_window",
        |ws, window, cx| {
            let mut shortcuts = ws.settings.shortcuts.clone();
            let entry = shortcuts.iter_mut().find(|entry| entry.id == "pane.float").unwrap();
            entry.custom_keys = Some(vec!["Alt+F".to_owned()]);
            ws.apply_shortcuts(shortcuts, window, cx);
        },
        "shortcuts",
        json!({"pane.float": "Alt+F"}),
    );
}

#[::core::prelude::v1::test]
fn resuming_a_paused_host_while_merging_a_rename_reopens_once() {
    use crate::settings::Settings;

    with_test_workspace(
        module_path!(),
        "resuming_a_paused_host_while_merging_a_rename_reopens_once",
        |template, cx| {
            let path = Settings::settings_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let sockets = crate::test_socket::socket_dir(&["server.sock"]);
            let rt = template.read(cx).unwrap().rt.clone();
            let endpoint = sockets.path().join("server.sock");
            // The replacement dial must stay on the fixture's socket.
            open_test_workspace_at(&rt, endpoint.to_str().unwrap(), cx)
                .update(cx, |ws, window, cx| {
                    std::fs::write(
                        &path,
                        json!({"remote_hosts": [
                            {"id": "test", "name": "Paused Host", "address": ws.endpoint(), "paused": true}
                        ]})
                        .to_string(),
                    )
                    .unwrap();
                    ws.settings = Settings::load();
                    ws.settings_base = ws.settings.clone();
                    ws.control_state.pause("Paused Host".into(), None);
                    Settings::update_committed(|s| s.remote_hosts[0].name = "Renamed Host".into()).unwrap();

                    let navigation = ws.navigation;
                    ws.resume_paused_host(window, cx);
                    assert_eq!(ws.navigation, navigation + 1, "one reopen per Resume click");
                    assert!(matches!(ws.status(), Link::Connecting));
                    assert_eq!(ws.settings.host_name(ws.endpoint()).as_deref(), Some("Renamed Host"));
                    let saved = Settings::read_committed().unwrap();
                    assert_eq!(ws.settings_base, saved);
                    assert!(!saved.is_host_paused(ws.endpoint()));
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_failed_toolbar_toggle_does_not_go_live_or_leak_into_the_next_save() {
    use crate::settings::{Settings, ToolbarLayout};

    with_test_workspace(
        module_path!(),
        "a_failed_toolbar_toggle_does_not_go_live_or_leak_into_the_next_save",
        |workspace, cx| {
            let path = Settings::settings_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let broken = br#"{"color_scheme":"#;
            std::fs::write(&path, broken).unwrap();
            workspace
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::ToggleToolbarLayout, window, cx);
                    let error = ws.toast.as_ref().unwrap();
                    assert!(error.danger && error.text.starts_with("Saving settings:"));
                    assert_eq!(std::fs::read(&path).unwrap(), broken);
                    let layouts = (ws.settings.toolbar_layout, ws.settings_base.toolbar_layout);
                    let layout_changed = ws.toolbar.layout_changed;

                    std::fs::write(&path, "{}").unwrap();
                    ws.command_in(Command::TextSize(Some(1.0)), window, cx);
                    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                    assert_eq!(
                        (layouts, layout_changed, raw),
                        (
                            (ToolbarLayout::Above, ToolbarLayout::Above),
                            false,
                            json!({"font_size": 15.0, "inactive_content_opacity": 70, "inactive_surface_opacity": 70})
                        )
                    );
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn toolbar_toggle_matches_the_window_even_if_the_committed_layout_differs() {
    use crate::settings::{Settings, ToolbarLayout::*};

    with_test_workspace(
        module_path!(),
        "toolbar_toggle_matches_the_window_even_if_the_committed_layout_differs",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    for (live, committed, expected) in
                        [(Above, Above, Left), (Left, Left, Above), (Above, Right, Left), (Right, Below, Above)]
                    {
                        let loaded = Settings::update_committed(|s| s.toolbar_layout = live).unwrap();
                        ws.apply_settings_from_window(loaded, window, cx);
                        Settings::update_committed(|s| s.toolbar_layout = committed).unwrap();
                        ws.command_in(Command::ToggleToolbarLayout, window, cx);
                        assert_eq!(Settings::read_committed().unwrap().toolbar_layout, expected);
                        assert_eq!(ws.settings.toolbar_layout, expected);
                        assert_eq!(ws.settings_base.toolbar_layout, expected);
                        assert!(ws.toolbar.layout_changed);
                    }
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn copy_debug_info_omits_the_connection_error() {
    with_test_clipboard_workspace_at(
        module_path!(),
        "copy_debug_info_omits_the_connection_error",
        "ssh://fixture-user@private.example.invalid:2222/fixture/rex.sock",
        |workspace, app| {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.control_state.gone("Could not run fixture-command with token=fixture-secret".into());
                        ws.command_in(Command::CopyDebugInfo, window, cx);
                        let text = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
                        assert!(text.contains("\nEndpoint: Remote host (SSH)\nConnected: no\n"), "{text}");
                        for private in [
                            "fixture-user",
                            "private.example.invalid",
                            "/fixture/rex.sock",
                            "fixture-command",
                            "fixture-secret",
                        ] {
                            assert!(!text.contains(private), "{text}");
                        }
                    })
                    .unwrap();
            })
        },
    );
}

fn with_activity_workspace(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static) {
    with_test_workspace(module_path!(), name, test);
}

/// Runs `test` on a headless workspace with no server, in a child
/// process of the test named `name` in `module` (the caller's
/// `module_path!()`).
pub(crate) fn with_test_workspace(
    module: &str,
    name: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static,
) {
    with_test_workspace_at(module, name, "activity-test", test);
}

pub(crate) fn with_test_workspace_at(
    module: &str,
    name: &str,
    endpoint: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static,
) {
    with_test_workspace_then_at(module, name, endpoint, false, move |workspace, cx| {
        test(workspace, cx);
        |_: &mut App| {}
    });
}

pub(crate) fn with_test_workspace_using(
    module: &str,
    name: &str,
    with_clipboard: bool,
    test: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static,
) {
    with_test_workspace_then(module, name, with_clipboard, move |workspace, cx| {
        test(workspace, cx);
        |_: &mut App| {}
    });
}

pub(crate) fn with_test_workspace_then<F: FnOnce(&mut App)>(
    module: &str,
    name: &str,
    with_clipboard: bool,
    test: impl FnOnce(WindowHandle<Workspace>, &mut App) -> F + 'static,
) {
    with_test_workspace_then_at(module, name, "activity-test", with_clipboard, test);
}

fn with_test_workspace_then_at<F: FnOnce(&mut App)>(
    module: &str,
    name: &str,
    endpoint: &str,
    with_clipboard: bool,
    test: impl FnOnce(WindowHandle<Workspace>, &mut App) -> F + 'static,
) {
    if with_clipboard {
        with_test_clipboard_workspace_at(module, name, endpoint, move |workspace, app| {
            let verify = app.update(|cx| test(workspace, cx));
            app.update(verify);
        });
    } else if test_workspace_child(module, name, |_, _| {}) {
        let endpoint = endpoint.to_owned();
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        Application::with_platform(gpui_linux::linux_platform(WindowingModes::HEADLESS))
            .with_assets(crate::icons::AppIcons)
            .with_windowing(WindowingRequest::Headless)
            .run(move |cx| {
                let workspace = open_test_workspace_at(rt.handle(), &endpoint, cx);
                test(workspace, cx)(cx);
                // Quit after the platform enters its event loop.
                cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
            });
    }
}

pub(crate) fn with_test_clipboard_workspace(
    module: &str,
    name: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestApp),
) {
    with_test_clipboard_workspace_at(module, name, "activity-test", test);
}

pub(crate) fn with_test_clipboard_workspace_at(
    module: &str,
    name: &str,
    endpoint: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestApp),
) {
    with_test_clipboard_workspace_configured_at(module, name, endpoint, |_, _| {}, test);
}

pub(crate) fn with_test_clipboard_workspace_configured(
    module: &str,
    name: &str,
    configure_child: impl FnOnce(&mut std::process::Command, &std::path::Path),
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestApp),
) {
    with_test_clipboard_workspace_configured_at(module, name, "activity-test", configure_child, test);
}

pub(crate) fn with_test_clipboard_workspace_configured_at(
    module: &str,
    name: &str,
    endpoint: &str,
    configure_child: impl FnOnce(&mut std::process::Command, &std::path::Path),
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestApp),
) {
    if !test_workspace_child(module, name, configure_child) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    // The Linux headless backend has no clipboard.
    let platform = gpui_linux::linux_platform(WindowingModes::HEADLESS);
    let mut app =
        gpui_kit::TestApp::with_text_system_and_assets(platform.text_system(), Arc::new(crate::icons::AppIcons));
    let workspace = app.update(|cx| open_test_workspace_at(rt.handle(), endpoint, cx));
    app.update(|cx| workspace.update(cx, |_, window, _| window.activate_window()).unwrap());
    test(workspace, &mut app);
}

pub(crate) fn with_test_native_input_workspace(
    module: &str,
    name: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::VisualTestContext),
) {
    with_test_text_workspace(module, name, |text| text, test);
}

/// `text` gets the native text system and gives the one to use.
pub(crate) fn with_test_text_workspace(
    module: &str,
    name: &str,
    text: impl FnOnce(Arc<dyn gpui_kit::PlatformTextSystem>) -> Arc<dyn gpui_kit::PlatformTextSystem>,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::VisualTestContext),
) {
    if !test_workspace_child(module, name, |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let platform = gpui_linux::linux_platform(WindowingModes::HEADLESS);
    let app = gpui_kit::TestAppContext::build_with_text_system(
        gpui_kit::TestDispatcher::new(0),
        None,
        text(platform.text_system()),
    );
    let workspace = app.update(|cx| open_test_workspace(rt.handle(), cx));
    let mut window = gpui_kit::VisualTestContext::from_window(workspace.into(), &app);
    window.update(|window, _| window.activate_window());
    window.run_until_parked();
    test(workspace, &mut window);
}

pub(crate) fn test_workspace_child(
    module: &str,
    name: &str,
    configure_child: impl FnOnce(&mut std::process::Command, &std::path::Path),
) -> bool {
    // The child keeps the workspace's settings and state off the real user's paths.
    const CHILD: &str = "REX_GUI_ACTIVITY_TEST_CHILD";
    let module = module.split_once("::").unwrap().1;
    let name = format!("{module}::{name}");
    if std::env::var(CHILD).as_deref() != Ok(&name) {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::Builder::new()
            .prefix("rex-ox-notice-actions-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", &name, "--nocapture"])
            .env(CHILD, &name)
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("XDG_STATE_HOME", home.path().join("state"))
            .env("XDG_RUNTIME_DIR", home.path())
            .env_remove("REX_GUI_BOUNDS")
            .env_remove("WAYLAND_SOCKET")
            .env_remove("XDG_ACTIVATION_TOKEN");
        configure_child(&mut child, home.path());
        let output = child.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return false;
    }
    true
}

pub(crate) fn open_test_workspace(rt: &Handle, cx: &mut App) -> WindowHandle<Workspace> {
    open_test_workspace_at(rt, "activity-test", cx)
}

pub(crate) fn open_test_workspace_at(rt: &Handle, endpoint: &str, cx: &mut App) -> WindowHandle<Workspace> {
    gpui_kit::init(cx);
    crate::scrollbars::install(cx);
    cx.open_window_sync(WindowOptions::default(), |window, cx| {
        cx.new(|cx| test_workspace_root_at(rt, endpoint, window, cx))
    })
    .unwrap()
}

pub(crate) fn test_workspace_root(rt: &Handle, window: &mut Window, cx: &mut Context<Workspace>) -> Workspace {
    test_workspace_root_at(rt, "activity-test", window, cx)
}

/// Build an empty root at a fixture endpoint without starting a network attachment.
pub(crate) fn test_workspace_root_at(
    rt: &Handle,
    endpoint: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Workspace {
    let mut ws = Workspace::build_base(
        rt.clone(),
        endpoint.into(),
        endpoint.into(),
        Default::default(),
        None,
        false,
        window,
        cx,
    );
    ws.motion = Style::Off;
    ws
}

#[::core::prelude::v1::test]
fn workspace_restores_its_animation_style_when_desktop_motion_returns() {
    use crate::settings::AnimationStyle;

    with_test_clipboard_workspace_configured(
        module_path!(),
        "workspace_restores_its_animation_style_when_desktop_motion_returns",
        |child, _| {
            child.env_remove("REX_GUI_MOTION");
        },
        |workspace, app| {
            app.update(|cx| {
                workspace.update(cx, |ws, _, _| ws.settings.animation_style = AnimationStyle::Snappy).unwrap();
            });
            let transitions =
                [(Style::Natural, Style::Snappy), (Style::Off, Style::Off), (Style::Natural, Style::Snappy)];
            for (system, expected) in transitions {
                app.update(|cx| {
                    if system == Style::Off {
                        workspace
                            .update(cx, |ws, _, _| {
                                ws.shine =
                                    Some(Shine { block: "pane".into(), rows: vec![(1, 0, 3)], start: Instant::now() });
                            })
                            .unwrap();
                    }
                    cx.set_global(SystemMotion(system));
                });
                app.read(|cx| {
                    let ws = workspace.read(cx).unwrap();
                    assert_eq!(ws.motion, expected, "system motion: {system:?}");
                    assert!(ws.shine.is_none(), "a cancelled copy sweep must not resume");
                });
            }
        },
    );
}

#[::core::prelude::v1::test]
fn notification_preflight_keeps_old_attention_and_owns_its_connecting_notice() {
    with_activity_workspace("notification_preflight_keeps_old_attention_and_owns_its_connecting_notice", |ws, cx| {
        ws.update(cx, |ws, _, _| {
            ws.surface.window_active = true;
            assert!(ws.front_tab_counts_as_seen());
            ws.switches.host = Some(PendingHostSwitch {
                seq: 7,
                address: "ssh://lab.invalid".into(),
                remote_control_host: None,
                target: session::HostTarget::Default,
                intent: SwitchIntent::Chosen,
                handle: ws.rt.spawn(std::future::pending::<()>()),
                sidebar_close: None,
                notification_raise: Some(NotificationRaise::Requested),
            });
            let connecting = Toast { host_switch_seq: Some(7), ..Toast::message("Connecting", false) };
            let lifetime = Duration::from_secs(10);
            let now = connecting.start + lifetime * 2;
            ws.toast = Some(connecting);
            ws.question_notices.toast = Some(Toast::message("Question", false));
            ws.prune_toast(now, lifetime);
            assert_eq!(ws.toast.as_ref().unwrap().host_switch_seq, Some(7));
            assert!(ws.question_notices.toast.is_none());
            assert!(!ws.front_tab_counts_as_seen());

            let connecting = ws.toast.take().unwrap();
            ws.toast = Some(Toast { host_switch_seq: Some(6), ..Toast::message("Stale", false) });
            ws.prune_toast(ws.toast.as_ref().unwrap().start, lifetime);
            assert!(ws.toast.is_none(), "a stale owner expires even at the start of the entrance");
            ws.toast("New notice", false);
            ws.choose_switch_target();
            ws.prune_toast(Instant::now(), lifetime);
            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "New notice");
            assert!(ws.front_tab_counts_as_seen());

            ws.toast = Some(connecting);
            ws.prune_toast(now, lifetime);
            assert!(ws.toast.is_none());
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn dismiss_notice_keeps_the_activity_popover_and_its_filter_focus() {
    with_activity_workspace("dismiss_notice_keeps_the_activity_popover_and_its_filter_focus", |workspace, cx| {
        let filter = workspace
            .update(cx, |ws, window, cx| {
                ws.command_in(Command::ViewActivity, window, cx);
                ws.toast("Test notice", false);
                ws.activity_panel.as_ref().unwrap().filter.clone()
            })
            .unwrap();
        cx.update_window(workspace.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let filter_focus = filter.read(cx).focus_handle(cx);
            assert!(filter_focus.is_focused(window));
            let key = Keystroke::parse("ctrl-alt-shift-.").unwrap();
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent { keystroke: key, is_held: false, prefer_character_input: false }),
                cx,
            );
            assert!(filter_focus.is_focused(window));
        })
        .unwrap();
        let ws = workspace.read(cx).unwrap();
        assert!(ws.toast.is_none(), "the Activity popover should dispatch Dismiss Notice");
        assert!(ws.activity_open());
        assert_eq!(ws.activity_panel.as_ref().unwrap().filter, filter);
        cx.update_window(workspace.into(), |_, window, cx| {
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: Keystroke::parse("ctrl-shift-.").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
        })
        .unwrap();
        assert!(!workspace.read(cx).unwrap().activity_open(), "Toggle Activity should close the popover");
    });
}

#[::core::prelude::v1::test]
fn session_step_lays_out_the_effective_new_session_hint() {
    use crate::switcher::LAID_OUT_NEW_SESSION_HINT;

    with_test_workspace(module_path!(), "session_step_lays_out_the_effective_new_session_hint", |workspace, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, _peer) = rt.block_on(test_control_peer());
        workspace
            .update(cx, |ws, window, cx| {
                ws.open_palette(crate::palette::Mode::Sessions, window, cx);
                bootstrap_test_control(ws, ctl.clone(), ws.accepted_epoch());
            })
            .unwrap();
        let hint = |cx: &mut App| {
            LAID_OUT_NEW_SESSION_HINT.take();
            cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            LAID_OUT_NEW_SESSION_HINT.take()
        };
        assert_eq!(hint(cx).as_deref(), Some("Ctrl+Shift+N"));

        let id = "session.new";
        let chord = crate::keybind::Chord::parse("Ctrl+Alt+Shift+J").unwrap();
        workspace
            .update(cx, |ws, _, _| {
                crate::keybind::remove_key(&mut ws.settings.shortcuts, id, "Ctrl+Shift+N");
                crate::keybind::record(&mut ws.settings.shortcuts, id, &chord).unwrap();
                ws.keys = crate::keybind::Keymap::new(&ws.settings.shortcuts);
            })
            .unwrap();
        assert_eq!(hint(cx).as_deref(), Some("Ctrl+Alt+Shift+J"));

        workspace
            .update(cx, |ws, _, _| {
                crate::keybind::remove_key(&mut ws.settings.shortcuts, id, "Ctrl+Alt+Shift+J");
                ws.keys = crate::keybind::Keymap::new(&ws.settings.shortcuts);
            })
            .unwrap();
        assert_eq!(hint(cx), None);
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn session_step_shortcut_activates_the_named_footer() {
    use futures::StreamExt;

    with_test_workspace(module_path!(), "session_step_shortcut_activates_the_named_footer", |workspace, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
        let label = "palette-named-session";
        workspace
            .update(cx, |ws, window, cx| {
                ws.open_palette(crate::palette::Mode::Sessions, window, cx);
                ws.palette.as_ref().unwrap().input.update(cx, |input, cx| input.set_value(label, window, cx));
                ws.rt = rt.handle().clone();
                bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), ws.shown_id().to_owned()));
            })
            .unwrap();
        cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        for is_held in [true, false] {
            let event = KeyDownEvent {
                keystroke: Keystroke::parse("ctrl-shift-n").unwrap(),
                is_held,
                prefer_character_input: false,
            };
            let result = cx
                .update_window(workspace.into(), |_, window, cx| {
                    window.dispatch_event(PlatformInput::KeyDown(event), cx)
                })
                .unwrap();
            assert!(!result.propagate);
            assert_eq!(workspace.read(cx).unwrap().palette.is_some(), is_held);
        }
        rt.block_on(async {
            let request = tokio::time::timeout(Duration::from_secs(5), peer.next()).await.unwrap();
            let request: Value = serde_json::from_str(&request.unwrap().unwrap().into_text().unwrap()).unwrap();
            assert_eq!(request["method"], "session.create");
            assert_eq!(request["payload"]["label"], label);
            ctl.close();
        });
    });
}

#[::core::prelude::v1::test]
fn dismiss_notice_works_with_the_palette_focused() {
    with_activity_workspace("dismiss_notice_works_with_the_palette_focused", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                ws.command_in(Command::OpenPalette, window, cx);
                ws.toast("Test notice", false);
            })
            .unwrap();
        cx.update_window(workspace.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: Keystroke::parse("ctrl-alt-shift-.").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
        })
        .unwrap();
        let ws = workspace.read(cx).unwrap();
        assert!(ws.toast.is_none());
        assert!(ws.palette.is_some());
    });
}

#[::core::prelude::v1::test]
fn a_setting_step_reads_a_unit_changed_while_it_is_open() {
    const NAME: &str = "client.setting.terminal.advanced_fonts.character_spacing";
    const PX: &str = "client.setting.terminal.advanced_fonts.character_spacing_px";
    with_activity_workspace("a_setting_step_reads_a_unit_changed_while_it_is_open", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                ws.open_palette(crate::palette::Mode::Setting(NAME), window, cx);
                let p = ws.palette.as_mut().unwrap();
                p.input.update(cx, |input, cx| input.set_value("3", window, cx));
                p.refilter(cx);
                assert_eq!(p.chosen(), Some(crate::palette::Action::Run(Command::Setting(NAME, Some(json!(3))))));

                // The Settings window or another client changes the unit while the step stays open.
                ws.settings.character_spacing_unit = crate::settings::CharacterSpacingUnit::Pixels;
                ws.refresh_status_palette(window, cx);
                let p = ws.palette.as_mut().unwrap();
                assert_eq!(p.chosen(), Some(crate::palette::Action::Run(Command::Setting(PX, Some(json!(3))))));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn view_activity_reopens_a_collapsed_sidebar_and_focuses_its_list() {
    with_activity_workspace("view_activity_reopens_a_collapsed_sidebar_and_focuses_its_list", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
                    ws.settings.toolbar_layout = layout;
                    ws.sidebar_open = true;
                    ws.command_in(Command::ToggleSidebar, window, cx);
                    assert!(!ws.sidebar_open && !ws.activity_open());

                    ws.command_in(Command::ViewActivity, window, cx);
                    assert!(ws.sidebar_open, "Activity must open the sidebar in {layout:?}");
                    assert!(ws.activity_sidebar);
                    assert!(ws.activity_focus.is_focused(window));

                    ws.surface.focus.focus(window, cx);
                    ws.command_in(Command::ViewActivity, window, cx);
                    assert!(ws.sidebar_open && ws.activity_sidebar);
                    assert!(ws.activity_focus.is_focused(window));

                    ws.command_in(Command::ToggleSidebar, window, cx);
                    assert!(!ws.sidebar_open && !ws.activity_open());
                    ws.command_in(Command::ViewActivity, window, cx);
                    assert!(ws.sidebar_open && ws.activity_sidebar);
                    assert!(ws.activity_focus.is_focused(window));

                    ws.command_in(Command::ToggleSidebar, window, cx);
                    assert!(!ws.sidebar_open);
                    ws.command_in(Command::ShowActivity, window, cx);
                    assert!(ws.sidebar_open && ws.activity_sidebar);
                    ws.command_in(Command::ShowActivity, window, cx);
                    assert!(ws.sidebar_open && !ws.activity_open());
                }
            })
            .unwrap();
    });
}

mod picker_install_tests;

pub(in crate::workspace) fn assert_focus_wire(text: &str, expected: &str) -> Value {
    let request: Value = serde_json::from_str(text).unwrap();
    let id = &request["id"];
    assert!(id.is_string(), "{text}");
    let prefix = format!(r#"{{"type":"request","id":{id},"#);
    assert_eq!(text.strip_prefix(&prefix), Some(expected), "{text}");
    request
}

#[::core::prelude::v1::test]
fn quick_switcher_routes_only_when_both_settings_are_on() {
    use crate::palette::{Action, Mode};

    with_activity_workspace("quick_switcher_routes_only_when_both_settings_are_on", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                let session = ws.shown_id().to_owned();
                let current = Some(Action::Switch(session.clone()));
                let tab = Some(Action::Go(session.clone(), crate::anything::Aim::Tab("w1".into())));
                for (developer_mode, new_quick_switcher) in [(false, false), (false, true), (true, false), (true, true)]
                {
                    ws.settings.developer_mode = developer_mode;
                    ws.settings.new_quick_switcher = new_quick_switcher;
                    let enabled = developer_mode && new_quick_switcher;

                    ws.command_in(Command::OpenSessions, window, cx);
                    assert_eq!(ws.switcher_is_open(), !enabled);
                    assert_eq!(ws.palette.as_ref().map(|p| &p.mode), enabled.then_some(&Mode::Anything));
                    if enabled {
                        assert_eq!(ws.palette.as_ref().unwrap().chosen(), current);
                    }
                    ws.close_switcher(window, cx);
                    ws.dismiss_palette(window, cx);

                    ws.command_in(Command::ViewActivity, window, cx);
                    assert_eq!(ws.activity_open(), !enabled);
                    assert_eq!(ws.palette.as_ref().map(|p| &p.mode), enabled.then_some(&Mode::Anything));
                    if enabled {
                        assert_eq!(ws.palette.as_ref().unwrap().chosen(), current);
                    }
                    ws.close_activity(window, cx);
                    ws.dismiss_palette(window, cx);
                }

                ws.activity.apply(&session, "b1", "program_status_changed", &json!({"record":{"state":"blocked"}}));
                ws.command_in(Command::ViewActivity, window, cx);
                assert_eq!(ws.palette.as_ref().unwrap().chosen(), tab);
                ws.dismiss_palette(window, cx);

                ws.command_in(Command::ShowActivity, window, cx);
                assert!(ws.activity_open());
                ws.close_activity(window, cx);

                ws.command_in(Command::OpenAnything, window, cx);
                assert_eq!(ws.palette.as_ref().unwrap().chosen(), tab);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn quick_switcher_action_toggles_and_sets_boolean_values() {
    with_activity_workspace("quick_switcher_action_toggles_and_sets_boolean_values", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                let name = "client.setting.developer.experimental.new_quick_switcher";
                let actions = crate::actions::ClientActions::new();
                let developer = "client.setting.developer.mode.enabled";
                let enable = actions.command(developer, Some(&json!({"value":true}))).unwrap();
                ws.command_in(enable, window, cx);
                for (args, enabled) in [
                    (None, true),
                    (None, false),
                    (Some(json!({"value":true})), true),
                    (Some(json!({"value":true})), true),
                    (Some(json!({"value":false})), false),
                    (Some(json!({"value":false})), false),
                ] {
                    ws.command_in(actions.command(name, args.as_ref()).unwrap(), window, cx);
                    assert_eq!(ws.settings.new_quick_switcher, enabled);
                    assert_eq!(crate::settings::Settings::load().new_quick_switcher, enabled);
                }
            })
            .unwrap();
    });
}

/// The keys and the menu act on the order the window shows, which can
/// include a drop the server has not echoed yet.
#[::core::prelude::v1::test]
fn keys_follow_the_order_the_window_shows() {
    use crate::chrome::tab_drag::{Move, TabReorder};
    let mut reorder = TabReorder::default();
    let mut ids: Vec<&str> = ["a", "b", "c"].to_vec();
    assert_eq!(tab_number(&ids, 2), Some("b"));
    // A drop of b to the end shows last; the second tab is then c.
    reorder.submit("s".into(), Move { tab: "b".into(), before: None });
    reorder.project("s", &mut ids, |id| *id);
    assert_eq!(ids, ["a", "c", "b"]);
    assert_eq!(tab_number(&ids, 2), Some("c"));
    assert_eq!(tab_number(&ids, 4), None);
    // Moving a forward in that order names c's neighbour, not the
    // server's next window.
    assert_eq!(
        move_tab_payload(&ids, 0, true, &json!("s")),
        Some(json!({"session_id": "s", "window_id": "a", "before_window_id": "b"}))
    );
}

#[::core::prelude::v1::test]
fn palette_commands_show_their_keys() {
    let items = crate::commands::commands(&crate::keybind::Keymap::default(), &crate::settings::Settings::default());
    for (title, keys) in [("Navigate Back", "Ctrl+Shift+'"), ("Select All in Pane", "Ctrl+Shift+A")] {
        assert_eq!(items.iter().find(|i| i.title == title).and_then(|i| i.keys.as_deref()), Some(keys));
    }
    for cmd in [
        Command::RenamePane,
        Command::ClearTerminal,
        Command::ResetTerminal,
        Command::NewFloat,
        Command::MinimizePane,
        Command::PromptJump(true),
        Command::PromptJump(false),
        Command::SplitLeft,
        Command::SplitUp,
        Command::RevealHeader,
        Command::RevealToolbar,
    ] {
        assert!(items.iter().any(|i| i.action == crate::palette::Action::Run(cmd.clone())), "{cmd:?}");
    }
}

fn view_at(revision: u64, flavor: &str, ui: Option<serde_json::Value>) -> Value {
    let mut view = focused_pane_view(flavor);
    let block = view["windows"][0]["layers"][0]["blocks"][0].as_object_mut().unwrap();
    match ui {
        Some(ui) => block.insert("ui".into(), ui),
        None => block.remove("ui"),
    };
    rex_core::block_view::stamp_rows(&mut view, revision);
    view
}

#[::core::prelude::v1::test]
fn a_pane_is_a_terminal_when_its_ui_list_says_so() {
    with_activity_workspace("a_pane_is_a_terminal_when_its_ui_list_says_so", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                let cases = [
                    (47, "org.example.pane", Some(json!(["terminal"])), true),
                    (47, "org.example.pane", Some(json!(["example-canvas", "terminal"])), true),
                    (47, "org.example.pane", Some(json!(["example-canvas"])), false),
                    (47, "com.superlogical.terminal.shell", None, false),
                    (47, "com.superlogical.terminal.shell", Some(json!([])), false),
                    (41, "com.superlogical.terminal.shell", None, true),
                    (41, "org.example.pane", Some(json!(["terminal"])), false),
                ];
                for (revision, flavor, ui, terminal) in cases {
                    show_test_snapshot(ws, view_at(revision, flavor, ui.clone()));
                    assert_eq!(ws.is_terminal_block("b1"), terminal, "r{revision} {flavor} {ui:?}");
                    let presentation = ws.block_presentation("b1");
                    assert_eq!(presentation.view == rex_core::block_view::View::Terminal, terminal);
                    assert_eq!(presentation.placeholder.is_none(), terminal);
                    assert_eq!(ws.check_remote_send_key(None).is_ok(), terminal, "r{revision} {flavor} {ui:?}");
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn host_drag_and_drop_members_present_the_same_panes() {
    with_activity_workspace("host_drag_and_drop_members_present_the_same_panes", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                let view = |members: bool| {
                    let mut blocks = json!([
                        {"block_id":"b1", "flavor":"com.superlogical.terminal.shell", "ui":["terminal"]},
                        {"block_id":"far", "flavor":"com.superlogical.terminal.shell", "ui":["terminal"]},
                        {"block_id":"browser", "flavor":"com.superlogical.fs.browser", "ui":["terminal"]},
                        {"block_id":"canvas", "flavor":"org.example.pane", "ui":["example-canvas"]},
                    ]);
                    if members {
                        for row in blocks.as_array_mut().unwrap().iter_mut().take(3) {
                            row["drop"] = json!(["file", "directory"]);
                        }
                        blocks[1]["host"] = json!("host:00000000-0000-4000-8000-000000000001");
                        blocks[2]["drag"] = json!(true);
                    }
                    let mut view = focused_pane_view("com.superlogical.terminal.shell");
                    view["windows"][0]["focused_block_id"] = json!("far");
                    view["windows"][0]["layers"][0]["blocks"] = blocks;
                    rex_core::block_view::stamp_rows(&mut view, 52);
                    view
                };
                let mut shown = Vec::new();
                for members in [false, true] {
                    show_test_snapshot(ws, view(members));
                    let panes: Vec<_> = ["b1", "far", "browser", "canvas"]
                        .into_iter()
                        .map(|id| {
                            let shown = ws.block_presentation(id);
                            (ws.is_terminal_block(id), shown.view, shown.title, shown.placeholder)
                        })
                        .collect();
                    shown.push((panes, ws.check_remote_send_key(None).is_ok()));
                }
                assert_eq!(shown[0], shown[1]);
                let terminals: Vec<_> = shown[1].0.iter().map(|pane| pane.0).collect();
                assert_eq!(terminals, [true, true, true, false]);
                assert!(shown[1].1);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_refreshed_view_changes_what_a_pane_presents() {
    with_activity_workspace("a_refreshed_view_changes_what_a_pane_presents", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                show_test_snapshot(ws, view_at(47, "org.example.pane", Some(json!(["terminal"]))));
                assert!(ws.is_terminal_block("b1"));
                show_test_snapshot(ws, view_at(47, "org.example.pane", Some(json!(["example-canvas"]))));
                assert!(!ws.is_terminal_block("b1"));
                let text = ws.block_presentation("b1").placeholder.unwrap();
                assert_eq!(
                    text,
                    "This client cannot display org.example.pane yet. It offers the interface example-canvas."
                );
                show_test_snapshot(ws, view_at(47, "org.example.pane", Some(json!(["terminal"]))));
                assert!(ws.is_terminal_block("b1"));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn onboarding_is_unchanged_by_the_ui_list() {
    with_activity_workspace("onboarding_is_unchanged_by_the_ui_list", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                for revision in [41, 47] {
                    show_test_snapshot(ws, view_at(revision, "com.superlogical.onboarding.onboarding", None));
                    assert!(!ws.is_terminal_block("b1"));
                    assert_eq!(ws.block_presentation("b1").view, rex_core::block_view::View::Onboarding);
                    assert!(crate::onboarding::is_onboarding(ws.snapshot().block("b1").unwrap().raw()));
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_failed_tab_state_save_points_at_the_apps_own_folder() {
    with_activity_workspace("a_failed_tab_state_save_points_at_the_apps_own_folder", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                ws.show_attention_save_failure();
                assert!(ws.toast.as_ref().unwrap().text.contains("Rex Ox's data folder"));
            })
            .unwrap();
    });
}
