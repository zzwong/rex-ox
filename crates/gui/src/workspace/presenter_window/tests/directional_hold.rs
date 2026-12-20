//! Keys typed after a directional pane choice wait for Rex to confirm that pane.

use super::*;
use crate::workspace::{
    directional_hold::{HOLD_LIMIT, KEYS_NOT_SENT, OTHER_PANE, PASTE_NOT_SENT, TOO_MANY},
    tests::pin_test_quick_tab,
};
use gpui_kit::TestApp;
use tokio::runtime::Runtime;

type Peer = crate::workspace::tests::TestPeer;

fn reports_releases(ws: &mut Workspace, block: &str) {
    let mut terminal = ghostty_vt::Terminal::new(Default::default()).unwrap();
    terminal.vt_write(b"\x1b[>11u");
    ws.terminals.install_fixture(block, rex_core::pane::Pane::for_terminal(terminal).unwrap());
}

fn hold_view(revision: u64, focused: &str) -> Value {
    let mut view = commands_view(false);
    view["revision"] = json!(revision);
    view["windows"][1]["focused_block_id"] = json!(focused);
    view
}

struct TabWindow {
    rt: Runtime,
    messages: tokio::sync::mpsc::UnboundedReceiver<Msg>,
    peer: Peer,
    presenter: WindowHandle<PresenterWindow>,
    surface: SurfaceKey,
    focus: Value,
}

/// A tab window chooses ALT, right of TARGET, and its focus request reaches the fake peer.
fn tab_window_move(owner: WindowHandle<Workspace>, app: &mut TestApp) -> TabWindow {
    tab_window_move_after(owner, app, &[])
}

/// Presses each key on TARGET first, so the move starts with those keys down.
fn tab_window_move_after(
    owner: WindowHandle<Workspace>,
    app: &mut TestApp,
    before: &[(&'static str, u32)],
) -> TabWindow {
    let (rt, mut peer, presenter) = app.update(|cx| setup_commands(owner, cx, "pane.focus.right", false));
    let mut messages = app.update(|cx| {
        owner
            .update(cx, |ws, _, _| {
                for block in [TARGET, ALT] {
                    reports_releases(ws, block);
                }
                ws.terminals.set_size_presenters(Default::default());
                start_ordered_worker(ws, &rt)
            })
            .unwrap()
    });
    app.update(|cx| presenter.update(cx, |_, window, _| window.activate_window()).unwrap());
    app.run_until_parked();
    let surface = app.update(|cx| SurfaceKey::Presenter(presenter.read(cx).unwrap().token));
    for &(key, code) in before {
        tab_key(app, presenter, key, code, false);
        rt.block_on(expect_key(&mut peer, TARGET, key, "press"));
    }
    app.update(|cx| press(presenter, cx, &binding_press()));
    app.update(|cx| admit_surface_submission(owner, cx, &rt, &mut messages));
    let focus = rt.block_on(next_routing_request(&mut peer));
    assert_eq!(focus["method"], "session.focus_block");
    assert_eq!(focus["payload"], json!({"session_id":"fixture", "block_id":ALT}));
    assert_eq!(hold_len(app, owner, surface), Some(0), "the move starts a hold");
    TabWindow { rt, messages, peer, presenter, surface, focus }
}

fn tab_key(app: &mut TestApp, presenter: WindowHandle<PresenterWindow>, key: &'static str, code: u32, held: bool) {
    app.update(|cx| {
        presenter
            .update(cx, |this, window, cx| {
                this.focus.focus(window, cx);
                assert!(window.is_window_active());
                terminal_keys::TEST_DOWN.set(Some(code));
                this.key_down(
                    &KeyDownEvent {
                        keystroke: Keystroke::parse(key).unwrap(),
                        is_held: held,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
                terminal_keys::TEST_DOWN.set(None);
            })
            .unwrap()
    });
}

fn tab_release(app: &mut TestApp, presenter: WindowHandle<PresenterWindow>, key: &'static str, code: u32) {
    app.update(|cx| {
        presenter
            .update(cx, |this, window, cx| {
                terminal_keys::TEST_UP.set(Some((code, Modifiers::default())));
                this.key_up(&KeyUpEvent { keystroke: Keystroke::parse(key).unwrap() }, window, cx);
                terminal_keys::TEST_UP.set(None);
            })
            .unwrap()
    });
}

#[allow(clippy::too_many_arguments)]
fn reply(
    rt: &Runtime,
    peer: &mut Peer,
    messages: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>,
    owner: WindowHandle<Workspace>,
    app: &mut TestApp,
    surface: SurfaceKey,
    request: &Value,
    payload: Value,
) {
    let mut reply = app.update(|cx| owner.read(cx).unwrap().directional_hold_reply(surface));
    rt.block_on(async {
        answer_request(peer, request, payload).await;
        let settled = tokio::time::timeout(std::time::Duration::from_secs(2), reply.wait_for(Option::is_some)).await;
        // A refusal closes the reply without a value.
        assert!(settled.is_ok(), "the focus reply must settle");
    });
    // The ordered worker reports the finished request to the window as well.
    while let Ok(msg) = messages.try_recv() {
        app.update(|cx| owner.update(cx, |ws, _, cx| ws.on_msg(msg, cx)).unwrap());
    }
}

fn admit(app: &mut TestApp, owner: WindowHandle<Workspace>, view: Value) {
    app.update(|cx| {
        owner
            .update(cx, |ws, _, cx| {
                assert!(ws.apply_view(view));
                ws.drain_directional_holds(cx);
            })
            .unwrap()
    });
    app.run_until_parked();
}

fn drain(app: &mut TestApp, owner: WindowHandle<Workspace>) {
    app.update(|cx| owner.update(cx, |ws, _, cx| ws.drain_directional_holds(cx)).unwrap());
    app.run_until_parked();
}

/// Terminal input requests, skipping size and ownership traffic from the view.
async fn next_input(peer: &mut Peer) -> Value {
    loop {
        let request = next_routing_request(peer).await;
        match request["method"].as_str() {
            Some("session.own_block") => {}
            Some("block.method") if request["payload"]["method"] == "resize" => {}
            _ => return request,
        }
        answer_request(peer, &request, json!({})).await;
    }
}

async fn expect_key(peer: &mut Peer, block: &str, key: &str, action: &str) {
    let request = next_input(peer).await;
    assert_eq!(request["method"], "client.key", "{request}");
    assert_eq!(request["payload"]["block_id"], block, "{request}");
    assert_eq!(request["payload"]["key"]["key"], key, "{request}");
    assert_eq!(request["payload"]["key"]["action"], action, "{request}");
    answer_request(peer, &request, json!({"handled": false})).await;
}

/// Every key request until the peer goes quiet, answering each one.
async fn keys_sent(peer: &mut Peer) -> Vec<(String, String, String)> {
    let mut keys = Vec::new();
    while let Ok(request) = tokio::time::timeout(std::time::Duration::from_millis(150), next_input(peer)).await {
        if request["method"] == "client.key" {
            let field = |name: &str| request["payload"]["key"][name].as_str().unwrap_or_default().to_owned();
            let block = request["payload"]["block_id"].as_str().unwrap_or_default().to_owned();
            keys.push((block, field("key"), field("action")));
        }
        answer_request(peer, &request, json!({"handled": false})).await;
    }
    keys
}

fn key_list(keys: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    keys.iter().map(|(block, key, action)| (block.to_string(), key.to_string(), action.to_string())).collect()
}

async fn refuse_request(peer: &mut Peer, request: &Value) {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let reply = json!({"type":"response", "id":request["id"], "seq":0, "error":{"code":"not_found", "message":"gone"}});
    peer.send(Message::text(reply.to_string())).await.unwrap();
}

fn age(app: &mut TestApp, owner: WindowHandle<Workspace>, surface: SurfaceKey) {
    app.update(|cx| owner.update(cx, |ws, _, _| ws.age_directional_hold(surface, HOLD_LIMIT)).unwrap());
}

fn without_alt(revision: u64) -> Value {
    let mut view = hold_view(revision, TARGET);
    let layer = &mut view["windows"][1]["layers"][0];
    layer["blocks"] = json!([{"block_id": TARGET, "flavor":"com.superlogical.terminal.shell"}]);
    layer["layout"] = json!({"block_id": TARGET});
    view
}

fn paint(app: &mut TestApp, presenter: WindowHandle<PresenterWindow>) {
    app.update(|cx| cx.update_window(presenter.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap());
}

async fn expect_nothing(peer: &mut Peer) {
    let result = tokio::time::timeout(std::time::Duration::from_millis(150), next_input(peer)).await;
    assert!(result.is_err(), "unexpected input: {result:?}");
}

fn pane_notice(app: &mut TestApp, owner: WindowHandle<Workspace>, surface: SurfaceKey) -> Option<&'static str> {
    app.update(|cx| owner.read(cx).unwrap().surface_for(surface).and_then(|s| s.pane_window_notice))
}

fn hold_len(app: &mut TestApp, owner: WindowHandle<Workspace>, surface: SurfaceKey) -> Option<usize> {
    app.update(|cx| owner.read(cx).unwrap().directional_hold_len(surface))
}

fn with_hold_test(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut TestApp)) {
    with_test_clipboard_workspace(module_path!(), name, test);
}

#[::core::prelude::v1::test]
fn tab_window_keys_wait_for_the_reply_and_matching_view() {
    with_hold_test("tab_window_keys_wait_for_the_reply_and_matching_view", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        tab_release(app, presenter, "f5", 71);
        tab_key(app, presenter, "f6", 72, false);
        assert_eq!(hold_len(app, owner, surface), Some(3));
        rt.block_on(expect_nothing(&mut peer));
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        drain(app, owner);
        rt.block_on(expect_nothing(&mut peer));
        admit(app, owner, hold_view(2, ALT));
        rt.block_on(async {
            expect_key(&mut peer, ALT, "f5", "press").await;
            expect_key(&mut peer, ALT, "f5", "release").await;
            expect_key(&mut peer, ALT, "f6", "press").await;
            expect_nothing(&mut peer).await;
        });
        // The press delivered from the hold keeps its release.
        tab_release(app, presenter, "f6", 72);
        rt.block_on(async {
            expect_key(&mut peer, ALT, "f6", "release").await;
            expect_nothing(&mut peer).await;
        });
        assert_eq!(hold_len(app, owner, surface), None);
        assert_eq!(pane_notice(app, owner, surface), None);
    });
}

#[::core::prelude::v1::test]
fn tab_window_keys_wait_when_the_view_arrives_before_the_reply() {
    with_hold_test("tab_window_keys_wait_when_the_view_arrives_before_the_reply", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        admit(app, owner, hold_view(2, ALT));
        tab_key(app, presenter, "f6", 72, false);
        rt.block_on(expect_nothing(&mut peer));
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        drain(app, owner);
        rt.block_on(async {
            expect_key(&mut peer, ALT, "f5", "press").await;
            expect_key(&mut peer, ALT, "f6", "press").await;
            expect_nothing(&mut peer).await;
        });
    });
}

#[::core::prelude::v1::test]
fn tab_window_discards_keys_when_rex_focuses_another_pane() {
    with_hold_test("tab_window_discards_keys_when_rex_focuses_another_pane", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        admit(app, owner, hold_view(2, TARGET));
        rt.block_on(expect_nothing(&mut peer));
        assert_eq!(hold_len(app, owner, surface), None);
        assert_eq!(pane_notice(app, owner, surface), Some(OTHER_PANE));
        // A later view that shows the chosen pane cannot revive the discarded keys.
        admit(app, owner, hold_view(3, ALT));
        rt.block_on(expect_nothing(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn tab_window_discards_keys_once_a_peer_moved_focus_away() {
    with_hold_test("tab_window_discards_keys_once_a_peer_moved_focus_away", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        admit(app, owner, hold_view(2, ALT));
        admit(app, owner, hold_view(3, TARGET));
        tab_key(app, presenter, "f6", 72, false);
        admit(app, owner, hold_view(4, ALT));
        paint(app, presenter);
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        drain(app, owner);
        // The window refuses input to a choice a peer contradicted, so the hold cannot finish.
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
        age(app, owner, surface);
        drain(app, owner);
        assert_eq!(hold_len(app, owner, surface), None);
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

#[::core::prelude::v1::test]
fn tab_window_discards_keys_when_rex_refuses_the_move() {
    with_hold_test("tab_window_discards_keys_when_rex_refuses_the_move", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, focus, .. } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        let mut settled = app.update(|cx| owner.read(cx).unwrap().directional_hold_reply(surface));
        rt.block_on(async {
            refuse_request(&mut peer, &focus).await;
            let closed = tokio::time::timeout(std::time::Duration::from_secs(2), settled.changed()).await;
            assert!(matches!(closed, Ok(Err(_))), "a refusal closes the reply");
        });
        drain(app, owner);
        assert_eq!(hold_len(app, owner, surface), None);
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
        admit(app, owner, hold_view(2, ALT));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

#[::core::prelude::v1::test]
fn tab_window_discards_keys_for_a_pane_that_closes_and_returns() {
    with_hold_test("tab_window_discards_keys_for_a_pane_that_closes_and_returns", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, focus, .. } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        admit(app, owner, without_alt(2));
        assert_eq!(hold_len(app, owner, surface), None);
        admit(app, owner, hold_view(3, ALT));
        rt.block_on(async {
            answer_request(&mut peer, &focus, json!({"revision": 3})).await;
            assert!(keys_sent(&mut peer).await.is_empty());
        });
    });
}

fn paste_during_hold(name: &str, text: String) {
    with_hold_test(name, move |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, focus, .. } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        app.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    ws.take_keymap(&json!({"bindings":[
                        {"keys":["alt+f6"], "action":"pane.focus.right"}, {"keys":["alt+f7"], "action":"pane.paste"},
                    ]}))
                })
                .unwrap()
        });
        let paste = KeyDownEvent {
            keystroke: Keystroke::parse("alt-f7").unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        app.update(|cx| press(presenter, cx, &paste));
        tab_key(app, presenter, "f6", 72, false);
        assert_eq!(hold_len(app, owner, surface), None);
        assert_eq!(pane_notice(app, owner, surface), Some(PASTE_NOT_SENT));
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        admit(app, owner, hold_view(2, ALT));
        rt.block_on(async {
            assert!(keys_sent(&mut peer).await.is_empty(), "keys around a refused paste are not sent");
            expect_nothing(&mut peer).await;
        });
    });
}

#[::core::prelude::v1::test]
fn tab_window_refuses_a_paste_during_the_hold() {
    paste_during_hold("tab_window_refuses_a_paste_during_the_hold", "synthetic paste".into());
}

#[::core::prelude::v1::test]
fn tab_window_refuses_an_oversized_paste_during_the_hold() {
    paste_during_hold("tab_window_refuses_an_oversized_paste_during_the_hold", "x".repeat(16 * 1024 * 1024 + 1));
}

#[::core::prelude::v1::test]
fn tab_window_discards_keys_past_the_bound() {
    with_hold_test("tab_window_discards_keys_past_the_bound", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, focus, .. } = tab_window_move(owner, app);
        for _ in 0..=256 {
            tab_key(app, presenter, "f5", 71, false);
        }
        assert_eq!(hold_len(app, owner, surface), None);
        assert_eq!(pane_notice(app, owner, surface), Some(TOO_MANY));
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        admit(app, owner, hold_view(2, ALT));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

#[::core::prelude::v1::test]
fn tab_window_repeat_of_an_earlier_key_does_not_fill_the_hold() {
    with_hold_test("tab_window_repeat_of_an_earlier_key_does_not_fill_the_hold", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } =
            tab_window_move_after(owner, app, &[("f7", 73)]);
        for _ in 0..300 {
            tab_key(app, presenter, "f7", 73, true);
        }
        tab_key(app, presenter, "f5", 71, false);
        assert_eq!(hold_len(app, owner, surface), Some(1));
        // The earlier key's release keeps its original pane.
        tab_release(app, presenter, "f7", 73);
        let before = rt.block_on(keys_sent(&mut peer));
        assert!(before.iter().all(|(block, key, _)| block == TARGET && key == "f7"), "{before:?}");
        assert_eq!(before.last(), Some(&(TARGET.to_owned(), "f7".to_owned(), "release".to_owned())));
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        admit(app, owner, hold_view(2, ALT));
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press")]));
        assert_eq!(pane_notice(app, owner, surface), None);
    });
}

#[::core::prelude::v1::test]
fn tab_window_refuses_fresh_input_until_the_late_view_arrives() {
    with_hold_test("tab_window_refuses_fresh_input_until_the_late_view_arrives", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        age(app, owner, surface);
        tab_key(app, presenter, "f6", 72, false);
        assert_eq!(hold_len(app, owner, surface), None);
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "the old pane must not take fresh input");
        admit(app, owner, hold_view(2, ALT));
        paint(app, presenter);
        tab_key(app, presenter, "f7", 73, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f7", "press")]));
    });
}

#[::core::prelude::v1::test]
fn tab_window_pointer_choice_ends_the_hold() {
    with_hold_test("tab_window_pointer_choice_ends_the_hold", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, focus, .. } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        app.update(|cx| {
            owner.update(cx, |ws, _, _| ws.with_surface(surface, |ws| ws.focus_presented_pane(TARGET))).unwrap()
        });
        assert_eq!(hold_len(app, owner, surface), None);
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        admit(app, owner, hold_view(2, ALT));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

#[::core::prelude::v1::test]
fn tab_window_second_move_ends_the_hold_without_another_request() {
    with_hold_test("tab_window_second_move_ends_the_hold_without_another_request", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, .. } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        app.update(|cx| press(presenter, cx, &binding_press()));
        assert_eq!(hold_len(app, owner, surface), None);
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
        rt.block_on(expect_nothing(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn tab_window_close_shows_the_notice_in_the_main_window() {
    with_hold_test("tab_window_close_shows_the_notice_in_the_main_window", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, .. } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        app.update(|cx| presenter.update(cx, |_, window, _| window.remove_window()).unwrap());
        assert_eq!(hold_len(app, owner, surface), None);
        app.update(|cx| {
            assert_eq!(owner.read(cx).unwrap().toast.as_ref().map(|t| t.text.as_ref()), Some(KEYS_NOT_SENT))
        });
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

struct MainMove {
    rt: Runtime,
    messages: tokio::sync::mpsc::UnboundedReceiver<Msg>,
    peer: Peer,
    focus: Value,
}

fn main_view(revision: u64, focused: &str) -> Value {
    let mut view = hold_view(revision, focused);
    view["active_window_id"] = json!("presented");
    view
}

/// Main addresses its move when it is the Quick Terminal or keeps its tab beside presenters.
fn main_move(owner: WindowHandle<Workspace>, app: &mut TestApp, quick: bool) -> MainMove {
    let (rt, mut peer, mut messages) = app.update(|cx| {
        owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, main_view(1, TARGET));
                for block in [TARGET, ALT] {
                    reports_releases(ws, block);
                }
                let messages = start_ordered_worker(ws, &rt);
                if quick {
                    pin_test_quick_tab(ws);
                } else {
                    present(ws, "peer", cx);
                }
                ws.command(Command::Focus("right"), cx);
                (rt, peer, messages)
            })
            .unwrap()
    });
    app.update(|cx| admit_surface_submission(owner, cx, &rt, &mut messages));
    let focus = rt.block_on(next_routing_request(&mut peer));
    assert_eq!(focus["method"], "session.focus_block");
    assert_eq!(focus["payload"], json!({"session_id":"fixture", "block_id":ALT}));
    assert_eq!(hold_len(app, owner, SurfaceKey::Main), Some(0), "the move starts a hold");
    MainMove { rt, messages, peer, focus }
}

fn main_key(app: &mut TestApp, owner: WindowHandle<Workspace>, name: &'static str, code: u32, action: &str) {
    app.update(|cx| {
        cx.update_window(owner.into(), |_, window, cx| {
            let keystroke = Keystroke::parse(name).unwrap();
            if action == "release" {
                terminal_keys::TEST_UP.set(Some((code, Modifiers::default())));
                window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                terminal_keys::TEST_UP.set(None);
            } else {
                terminal_keys::TEST_DOWN.set(Some(code));
                let event = KeyDownEvent { keystroke, is_held: action == "repeat", prefer_character_input: false };
                window.dispatch_event(PlatformInput::KeyDown(event), cx);
                terminal_keys::TEST_DOWN.set(None);
            }
        })
        .unwrap()
    });
}

fn paint_main(app: &mut TestApp, owner: WindowHandle<Workspace>) {
    app.update(|cx| cx.update_window(owner.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap());
}

fn main_keys_wait_for_proof(name: &str, quick: bool) {
    with_hold_test(name, move |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus } = main_move(owner, app, quick);
        main_key(app, owner, "f5", 71, "press");
        main_key(app, owner, "f5", 71, "release");
        main_key(app, owner, "f6", 72, "press");
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), Some(3));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 2}));
        drain(app, owner);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "the reply alone names no pane");
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        drain(app, owner);
        let sent = key_list(&[(ALT, "f5", "press"), (ALT, "f5", "release"), (ALT, "f6", "press")]);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), sent);
        main_key(app, owner, "f6", 72, "release");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f6", "release")]));
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None);
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_keys_wait_for_the_reply_and_matching_view() {
    main_keys_wait_for_proof("quick_terminal_keys_wait_for_the_reply_and_matching_view", true);
}

#[::core::prelude::v1::test]
fn main_with_presenters_keys_wait_for_the_reply_and_matching_view() {
    main_keys_wait_for_proof("main_with_presenters_keys_wait_for_the_reply_and_matching_view", false);
}

#[::core::prelude::v1::test]
fn quick_terminal_discards_keys_when_rex_focuses_another_pane() {
    with_hold_test("quick_terminal_discards_keys_when_rex_focuses_another_pane", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus } = main_move(owner, app, true);
        main_key(app, owner, "f5", 71, "press");
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 2}));
        admit(app, owner, main_view(2, TARGET));
        paint_main(app, owner);
        drain(app, owner);
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None);
        app.update(|cx| assert_eq!(owner.read(cx).unwrap().toast.as_ref().map(|t| t.text.as_ref()), Some(OTHER_PANE)));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_discards_keys_once_a_peer_moved_focus_away() {
    with_hold_test("quick_terminal_discards_keys_once_a_peer_moved_focus_away", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus } = main_move(owner, app, true);
        main_key(app, owner, "f5", 71, "press");
        admit(app, owner, main_view(2, ALT));
        admit(app, owner, main_view(3, TARGET));
        paint_main(app, owner);
        main_key(app, owner, "f6", 72, "press");
        admit(app, owner, main_view(4, ALT));
        paint_main(app, owner);
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 2}));
        drain(app, owner);
        // Main refuses input to a choice a peer contradicted, so the hold runs out instead.
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
        age(app, owner, SurfaceKey::Main);
        drain(app, owner);
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None);
        app.update(|cx| {
            assert_eq!(owner.read(cx).unwrap().toast.as_ref().map(|t| t.text.as_ref()), Some(KEYS_NOT_SENT))
        });
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

#[::core::prelude::v1::test]
fn ordinary_main_lets_rex_route_keys_after_a_server_resolved_move() {
    with_hold_test("ordinary_main_lets_rex_route_keys_after_a_server_resolved_move", |owner, app| {
        paint_main(app, owner);
        let (rt, mut peer) = app.update(|cx| {
            owner
                .update(cx, |ws, _, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_view(1, TARGET));
                    for block in [TARGET, ALT] {
                        reports_releases(ws, block);
                    }
                    drop(start_ordered_worker(ws, &rt));
                    ws.command(Command::Focus("right"), cx);
                    (rt, peer)
                })
                .unwrap()
        });
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None, "Rex resolves this move itself");
        main_key(app, owner, "f5", 71, "press");
        let focus = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(focus["method"], "session.focus_direction");
        // Rex keeps TARGET focused although the client would have predicted ALT.
        admit(app, owner, main_view(2, TARGET));
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        let sent = rt.block_on(keys_sent(&mut peer));
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_ne!(sent[0].0, ALT, "the key must follow Rex's focus, not the prediction");
        assert_eq!((sent[0].1.as_str(), sent[0].2.as_str()), ("f5", "press"));
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_refuses_a_paste_during_the_hold() {
    with_hold_test("quick_terminal_refuses_a_paste_during_the_hold", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut peer, focus, .. } = main_move(owner, app, true);
        main_key(app, owner, "f5", 71, "press");
        app.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("synthetic paste".into())));
        app.update(|cx| owner.update(cx, |ws, _, cx| ws.command(Command::Paste, cx)).unwrap());
        main_key(app, owner, "f6", 72, "press");
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None);
        app.update(|cx| {
            assert_eq!(owner.read(cx).unwrap().toast.as_ref().map(|t| t.text.as_ref()), Some(PASTE_NOT_SENT))
        });
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        rt.block_on(async {
            assert!(keys_sent(&mut peer).await.is_empty(), "keys around a refused paste are not sent");
            expect_nothing(&mut peer).await;
        });
    });
}
