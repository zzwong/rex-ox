use super::pane_window::{PaneDropSizing, pane_window_revision};
use super::post_restore::RestoreRead;
use super::*;
use crate::workspace::{
    Attachment, Command, Ordered, ordered_queue, terminal_keys,
    tests::{
        accept_test_terminal_generation, bootstrap_test_display, bootstrap_test_terminal_peer, destroy_test_shown,
        drag_resize::{input, reply, request, request_method, up},
        install_test_switch, install_test_terminal_peer_with_short_reply_deadline, reconnect_test_peer,
        show_test_snapshot, start_ordered_worker, test_control_peer, with_test_clipboard_workspace,
        with_test_workspace, with_test_workspace_using,
    },
};
use crate::{split::place_stage_layer, stage::Metrics};
use rex_core::input::PhysicalKey;
use serde_json::{Value, json};

mod commands;
mod key_release;

mod focus_restore;
mod key_focus;
mod notices;
mod opening;
mod pointer_focus;
mod window_lifecycle;

fn view(session: &str, revision: u64, tabs: &[&str]) -> Value {
    json!({"session_id": session, "revision": revision, "active_window_id": tabs.first(),
        "windows": tabs.iter().map(|tab| json!({"window_id": tab, "layers": []})).collect::<Vec<_>>()})
}

fn setup(ws: &mut Workspace) {
    bootstrap_test_display(ws, "shown", 1);
    show_test_snapshot(ws, view("shown", 1, &["one", "two"]));
}

fn present(ws: &mut Workspace, tab: &str, cx: &mut Context<Workspace>) -> WindowHandle<PresenterWindow> {
    ws.open_test_presenter(tab, cx).downcast().unwrap()
}

fn main_tab_view(revision: u64, active: &str, tabs: &[&str]) -> Value {
    json!({"session_id": "fixture", "revision": revision, "active_window_id": active,
        "windows": tabs.iter().map(|tab| {
            let block = format!("{tab}-pane");
            json!({"window_id": tab, "focused_block_id": block, "layers": [{
                "kind": "tiled", "layout": {"block_id": block}, "blocks": [
                    {"block_id": block, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]}
                ]
            }]})
        }).collect::<Vec<_>>()
    })
}

fn split_main_tab(view: &mut Value) {
    let layer = &mut view["windows"][0]["layers"][0];
    layer["blocks"].as_array_mut().unwrap().push(json!({
        "block_id":"next", "flavor":"com.superlogical.terminal.shell", "ui":["terminal"]
    }));
    layer["layout"] = json!({"split": {
        "direction":"horizontal", "ratio":0.5,
        "before":{"block_id":"main-pane"}, "after":{"block_id":"next"},
    }});
}

fn physical_text(ws: &mut Workspace, text: char, cx: &mut Context<Workspace>) {
    ws.send_key_with_prefix(
        rex_core::keys::RexKey::typed(text),
        &[],
        Some(PhysicalKey { code: 53, pair_release: true }),
        cx,
    );
}

fn release_binding(
    owner: WindowHandle<Workspace>,
    cx: &mut App,
    rt: &tokio::runtime::Runtime,
    replies: &mut tokio::sync::mpsc::UnboundedReceiver<crate::workspace::Msg>,
) {
    let check = rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(2), replies.recv()).await.unwrap().unwrap()
    });
    assert!(matches!(check, crate::workspace::Msg::SubmitSurface(_)));
    owner.update(cx, |ws, _, cx| ws.on_msg(check, cx)).unwrap();
}

fn binding_press() -> KeyDownEvent {
    KeyDownEvent { keystroke: Keystroke::parse("alt-f6").unwrap(), is_held: false, prefer_character_input: false }
}

fn back_fixture(
    owner: WindowHandle<Workspace>,
    resumed: bool,
    app: &mut App,
) -> (
    [WindowHandle<PresenterWindow>; 2],
    tokio::runtime::Runtime,
    rex_core::control::Control,
    super::super::tests::TestPeer,
) {
    let (windows, rt, listener, peer, ctl) = owner
        .update(app, |ws, window, cx| {
            let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
            assert!(ws.apply_view(view("fixture", 1, &["one", "two"])));
            let windows = [present(ws, "one", cx), present(ws, "two", cx)];
            ws.observe_test_host_lost(window, cx);
            ws.on_view(view("fixture", 2, &["two"]));
            (windows, rt, listener, peer, ws.installed_control().unwrap().clone())
        })
        .unwrap();
    drop(peer);
    let peer = rt.block_on(reconnect_test_peer(&listener, &ctl, resumed));
    owner
        .update(app, |ws, window, cx| {
            ws.on_event(rex_core::control::Event::Back { connection: ctl.connection(), resumed }, window, cx);
            assert_eq!(ws.accepted_epoch(), ctl.connection());
            if resumed {
                assert!(!ws.apply_view(view("fixture", 1, &["two"])));
            }
        })
        .unwrap();
    (windows, rt, ctl, peer)
}

#[::core::prelude::v1::test]
fn undo_returns_a_tab_inline_even_if_no_intermediate_view_removed_it() {
    with_test_workspace(
        module_path!(),
        "undo_returns_a_tab_inline_even_if_no_intermediate_view_removed_it",
        |owner, cx| {
            let fixture = owner
                .update(cx, |ws, _, cx| {
                    let fixture = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, view("fixture", 1, &["one", "two"]));
                    ws.command(Command::ShowTabWindow(None), cx);
                    let token = ws.presented_tab("one").unwrap();
                    let (tx, mut ordered) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    ws.command(Command::CloseCurrentTab, cx);
                    assert!(matches!(ordered.try_recv(), Ok(Ordered::Close(..))));
                    assert!(ws.presented_tab_close_pending(token));
                    ws.finish_undo_close(
                        ws.navigation,
                        super::super::UndoOutcome::Restored { session: "fixture".into(), tab: Some("one".into()) },
                        cx,
                    );
                    assert!(ws.presented_tab("one").is_none());
                    assert!(ws.snapshot().window("one").is_some());
                    fixture
                })
                .unwrap();
            owner.read(cx).unwrap().installed_control().unwrap().close();
            drop(fixture);
        },
    );
}

fn close_after_cut(resumed: bool, test: &str) {
    use std::time::Duration;

    with_test_workspace(module_path!(), test, move |owner, cx| {
        let (rt, listener, mut relay, ctl, token, mut replies) = owner
            .update(cx, |ws, _, cx| {
                let (rt, listener, relay) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, view("fixture", 1, &["one", "two"]));
                present(ws, "one", cx);
                let token = ws.presented_tab("one").unwrap();
                let replies = start_ordered_worker(ws, &rt);
                ws.command(Command::CloseCurrentTab, cx);
                assert!(ws.presented_tab_close_pending(token));
                (rt, listener, relay, ws.installed_control().unwrap().clone(), token, replies)
            })
            .unwrap();
        let old_epoch = ctl.connection();
        let status = rt.block_on(async {
            let id = request(&mut relay, "session.attach", json!({"session_id":"fixture"})).await;
            reply(&mut relay, id, json!({"view":view("fixture", 1, &["one", "two"])})).await;
            let close = request_method(&mut relay, "session.close_window").await;
            assert_eq!(close["payload"]["window_id"], "one");
            // Cut at the relay, without applying the close or answering it.
            drop(relay);
            tokio::time::timeout(Duration::from_secs(5), replies.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(status, Msg::Status(_)));
        owner
            .update(cx, |ws, window, cx| {
                ws.on_msg(status, cx);
                assert!(ws.presented_tab_close_pending(token));
                ws.observe_test_host_lost(window, cx);
            })
            .unwrap();

        let mut relay = rt.block_on(reconnect_test_peer(&listener, &ctl, resumed));
        let connection = ctl.connection();
        assert_ne!(connection, old_epoch);
        let close = owner
            .update(cx, |ws, window, cx| {
                let (tx, mut jobs) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                ws.on_event(rex_core::control::Event::Back { connection, resumed }, window, cx);
                assert_eq!(ws.accepted_epoch(), connection);
                accept_test_terminal_generation(ws, true);
                assert!(ws.apply_view(view("fixture", 2, &["one", "two"])));
                assert_eq!(ws.presented_tab("one"), resumed.then_some(token));
                if resumed {
                    ws.restore_presented_tab(token, cx);
                    assert!(matches!(jobs.try_recv(), Ok(Ordered::PostRestoreView { .. })));
                    ws.post_restore_view(
                        token,
                        ws.incarnation(),
                        connection,
                        "fixture".into(),
                        Some(view("fixture", 2, &["one", "two"])),
                        cx,
                    );
                }
                assert!(jobs.try_recv().is_err(), "recovery and Restore must not resend the close");
                assert_eq!(ws.main_tab_id(), Some("one"));
                assert!(ws.presented_tab("one").is_none());
                ws.command(Command::CloseCurrentTab, cx);
                let Ok(Ordered::Close(close, _)) = jobs.try_recv() else {
                    panic!("explicit Close Tab must work again")
                };
                assert!(jobs.try_recv().is_err(), "the user asked to close once");
                close
            })
            .unwrap();
        rt.block_on(async {
            let attachments = crate::attachments::Attachments::new(ctl.clone(), connection, "fixture".into());
            let (tx, mut replies) = tokio::sync::mpsc::unbounded_channel();
            let server = async {
                loop {
                    let call = super::super::tests::drag_resize::next_request(&mut relay).await;
                    let payload = match call["method"].as_str() {
                        Some("session.attach") => json!({"view":view("fixture", 2, &["one", "two"])}),
                        Some("session.close_window") => {
                            assert_eq!(
                                call["payload"],
                                json!({"session_id":"fixture", "window_id":"one", "undoable_for_secs":60})
                            );
                            reply(&mut relay, call["id"].clone(), json!({"revision":3})).await;
                            break;
                        }
                        _ => json!({}),
                    };
                    reply(&mut relay, call["id"].clone(), payload).await;
                }
            };
            let (run, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(close.run_close(&tx, &attachments), server)
            })
            .await
            .unwrap();
            assert!(!run.outcome_unknown && run.completed && replies.try_recv().is_err());
        });
        owner
            .update(cx, |ws, _, cx| {
                ws.on_msg(
                    Msg::View {
                        control_id: ws.incarnation(),
                        connection,
                        session: "fixture".into(),
                        view: view("fixture", 3, &["two"]),
                    },
                    cx,
                );
                assert!(ws.snapshot().window("one").is_none());
                assert_eq!(ws.main_tab_id(), Some("two"));
            })
            .unwrap();
        ctl.close();
    });
}

async fn next_request(peer: &mut super::super::tests::TestPeer) -> Value {
    use futures::StreamExt;
    let message = tokio::time::timeout(std::time::Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
    serde_json::from_str(&message.into_text().unwrap()).unwrap()
}

async fn next_focus_wire(peer: &mut super::super::tests::TestPeer, expected: &str) -> Value {
    use futures::StreamExt;
    let message = tokio::time::timeout(std::time::Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
    super::super::tests::assert_focus_wire(&message.into_text().unwrap(), expected)
}

async fn answer_request(peer: &mut super::super::tests::TestPeer, request: &Value, payload: Value) {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    peer.send(Message::text(json!({"type":"response", "id":request["id"], "seq":0, "payload":payload}).to_string()))
        .await
        .unwrap();
}

async fn next_routing_request(peer: &mut super::super::tests::TestPeer) -> Value {
    loop {
        let request = next_request(peer).await;
        if request["method"] != "data.connect" {
            return request;
        }
        answer_request(peer, &request, json!({})).await;
    }
}

async fn no_input(peer: &mut super::super::tests::TestPeer) {
    let result = tokio::time::timeout(std::time::Duration::from_millis(100), next_routing_request(peer)).await;
    assert!(result.is_err(), "unexpected input: {result:?}");
}

pub(super) struct OpenProbe {
    pub(super) attempts: usize,
    pub(super) fail: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseFailure {
    StaleConnection,
    AttachTimeout,
    Refused,
    CloseTimeout,
    ReplyLost,
}

#[::core::prelude::v1::test]
fn close_tab_after_restore_sends_a_new_close_on_the_resumed_connection() {
    close_after_cut(true, "close_tab_after_restore_sends_a_new_close_on_the_resumed_connection");
}

#[::core::prelude::v1::test]
fn close_tab_sends_a_new_close_on_a_fresh_client() {
    close_after_cut(false, "close_tab_sends_a_new_close_on_a_fresh_client");
}
