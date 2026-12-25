//! Keys typed after a directional pane choice wait for Rex to confirm that pane.

use super::*;
use crate::workspace::{
    directional_hold::{DEADLINE, KEYS_NOT_SENT, OTHER_PANE, PASTE_NOT_SENT, RECOVERY_AFTER, TEXT_NOT_SENT, TOO_MANY},
    tests::{bootstrap_test_terminal_peer_with_revision, pin_test_quick_tab},
};
use gpui_kit::TestApp;
use rex_core::control::API_REVISION;
use tokio::runtime::Runtime;

#[path = "directional_hold_recovery.rs"]
mod recovery;
#[path = "directional_regressions.rs"]
mod regressions;
#[path = "directional_hold_repeat.rs"]
mod repeat;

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
    let focus = rt.block_on(next_input(&mut peer));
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
    // The window's own channel carries the reply's revision floor.
    app.run_until_parked();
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

/// The next request other than the size and ownership traffic a paint sends.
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
    refuse_request_with(peer, request, "not_found").await;
}

async fn refuse_request_with(peer: &mut Peer, request: &Value, code: &str) {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let reply = json!({"type":"response", "id":request["id"], "seq":0, "error":{"code":code, "message":"synthetic"}});
    peer.send(Message::text(reply.to_string())).await.unwrap();
}

fn age(app: &mut TestApp, owner: WindowHandle<Workspace>, surface: SurfaceKey) {
    age_by(app, owner, surface, DEADLINE);
}

fn age_by(app: &mut TestApp, owner: WindowHandle<Workspace>, surface: SurfaceKey, by: std::time::Duration) {
    app.update(|cx| owner.update(cx, |ws, _, _| ws.age_directional_hold(surface, by)).unwrap());
}

fn without_alt(revision: u64) -> Value {
    let mut view = hold_view(revision, TARGET);
    let layer = &mut view["windows"][1]["layers"][0];
    layer["blocks"] = json!([{"block_id": TARGET, "flavor":"com.superlogical.terminal.shell"}]);
    layer["layout"] = json!({"block_id": TARGET});
    view
}

fn paint(app: &mut TestApp, presenter: WindowHandle<PresenterWindow>) {
    app.update(|cx| {
        cx.update_window(presenter.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            while window.simulate_next_frame(cx) > 0 {}
        })
        .unwrap()
    });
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

/// The hold discarded what it held and refuses more input until the move settles.
fn assert_refusing(app: &mut TestApp, owner: WindowHandle<Workspace>, surface: SurfaceKey) {
    assert_eq!(hold_len(app, owner, surface).unwrap_or(0), 0);
    assert!(app.update(|cx| owner.read(cx).unwrap().directional_hold_refusing(surface)), "the hold must refuse input");
}

fn with_hold_test(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut TestApp)) {
    with_hold_test_at(module_path!(), name, test);
}

fn with_hold_test_at(module: &str, name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut TestApp)) {
    with_test_clipboard_workspace(module, name, |owner, app| {
        // A slow machine passes the settle time before the first paint, so every run sends sizes at once.
        let settled = std::time::Instant::now() - crate::workspace::terminal_streams::RESIZE_SETTLE;
        app.update(|cx| owner.update(cx, |ws, _, _| ws.clock = settled).unwrap());
        test(owner, app);
    });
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
        assert_eq!(hold_len(app, owner, surface), None, "the whole queue goes in one pass");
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
        assert_refusing(app, owner, surface);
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
        assert_refusing(app, owner, surface);
        assert_eq!(pane_notice(app, owner, surface), Some(PASTE_NOT_SENT));
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        admit(app, owner, hold_view(2, ALT));
        rt.block_on(async {
            assert!(keys_sent(&mut peer).await.is_empty(), "keys around a refused paste are not sent");
            expect_nothing(&mut peer).await;
        });
        // Once the move settles and its view is painted, typing reaches the confirmed pane.
        paint(app, presenter);
        tab_key(app, presenter, "f7", 73, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f7", "press")]));
        assert_eq!(hold_len(app, owner, surface), None);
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
        assert_refusing(app, owner, surface);
        assert_eq!(pane_notice(app, owner, surface), Some(TOO_MANY));
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        admit(app, owner, hold_view(2, ALT));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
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
        assert_refusing(app, owner, surface);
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
        assert_refusing(app, owner, surface);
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
        assert_refusing(app, owner, surface);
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
    listener: tokio::net::TcpListener,
}

fn main_view(revision: u64, focused: &str) -> Value {
    let mut view = hold_view(revision, focused);
    view["active_window_id"] = json!("presented");
    view
}

/// Main addresses its move when it is the Quick Terminal or keeps its tab beside presenters.
fn main_move(owner: WindowHandle<Workspace>, app: &mut TestApp, quick: bool) -> MainMove {
    main_move_after(owner, app, quick, &[])
}

/// Presses each key on TARGET first, so the move starts with those keys down.
fn main_move_after(
    owner: WindowHandle<Workspace>,
    app: &mut TestApp,
    quick: bool,
    before: &[(&'static str, u32)],
) -> MainMove {
    main_move_from(owner, app, quick, before, main_view(1, TARGET), API_REVISION)
}

fn main_move_from(
    owner: WindowHandle<Workspace>,
    app: &mut TestApp,
    quick: bool,
    before: &[(&'static str, u32)],
    first: Value,
    revision: u64,
) -> MainMove {
    let (rt, listener, mut peer, mut messages) = app.update(|cx| {
        owner
            .update(cx, |ws, _, cx| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer_with_revision(ws, revision);
                show_test_snapshot(ws, first);
                for block in [TARGET, ALT] {
                    reports_releases(ws, block);
                }
                let messages = start_ordered_worker(ws, &rt);
                if quick {
                    pin_test_quick_tab(ws);
                } else {
                    present(ws, "peer", cx);
                }
                (rt, listener, peer, messages)
            })
            .unwrap()
    });
    for &(key, code) in before {
        main_key(app, owner, key, code, "press");
        rt.block_on(expect_key(&mut peer, TARGET, key, "press"));
    }
    app.update(|cx| owner.update(cx, |ws, _, cx| ws.command(Command::Focus("right"), cx)).unwrap());
    app.update(|cx| admit_surface_submission(owner, cx, &rt, &mut messages));
    let focus = rt.block_on(next_input(&mut peer));
    assert_eq!(focus["method"], "session.focus_block");
    assert_eq!(focus["payload"], json!({"session_id":"fixture", "block_id":ALT}));
    assert_eq!(hold_len(app, owner, SurfaceKey::Main), Some(0), "the move starts a hold");
    MainMove { rt, messages, peer, focus, listener }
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

/// Draws Main and runs the frame callbacks that confirm the drawn focus reached the screen.
fn paint_main(app: &mut TestApp, owner: WindowHandle<Workspace>) {
    app.update(|cx| {
        cx.update_window(owner.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            while window.simulate_next_frame(cx) > 0 {}
        })
        .unwrap()
    });
}

fn main_keys_wait_for_proof(name: &str, quick: bool) {
    with_hold_test(name, move |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, quick);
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
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, true);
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
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, true);
        main_key(app, owner, "f5", 71, "press");
        admit(app, owner, main_view(2, ALT));
        admit(app, owner, main_view(3, TARGET));
        paint_main(app, owner);
        main_key(app, owner, "f6", 72, "press");
        admit(app, owner, main_view(4, ALT));
        paint_main(app, owner);
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 2}));
        drain(app, owner);
        // The key typed before the peer's move was meant for the confirmed pane; the one typed after was not.
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press")]));
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None);
        assert_eq!(toast(app, owner).as_deref(), Some(OTHER_PANE));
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
        let focus = rt.block_on(next_input(&mut peer));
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
        assert_refusing(app, owner, SurfaceKey::Main);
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

/// Runs the worker briefly and hands every message it sent back to the window.
fn pump(
    rt: &Runtime,
    messages: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>,
    owner: WindowHandle<Workspace>,
    app: &mut TestApp,
) {
    while let Some(msg) = rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_millis(150), messages.recv()).await.ok().flatten()
    }) {
        app.update(|cx| owner.update(cx, |ws, _, cx| ws.on_msg(msg, cx)).unwrap());
    }
    drain(app, owner);
}

fn toast(app: &mut TestApp, owner: WindowHandle<Workspace>) -> Option<String> {
    app.update(|cx| owner.read(cx).unwrap().toast.as_ref().map(|t| t.text.to_string()))
}

fn availability(app: &mut TestApp, owner: WindowHandle<Workspace>, block: &str, unavailable: bool) {
    let mut payload = json!({"block_id": block});
    if unavailable {
        payload["availability"] = json!({"state": "unavailable", "reason": "plugin_crashed", "message": "synthetic"});
    }
    let event = json!({"type": "session_event", "payload": {"session_id": "fixture",
        "event": {"type": "block_availability_changed", "payload": payload}}});
    app.update(|cx| {
        owner
            .update(cx, |ws, window, cx| {
                let connection = ws.accepted_epoch();
                ws.on_server_event(1, &event, (connection, std::time::Instant::now(), window), cx);
                ws.drain_directional_holds(cx);
            })
            .unwrap()
    });
}

#[::core::prelude::v1::test]
fn tab_window_discards_keys_for_a_pane_that_was_unavailable_before_the_reply() {
    with_hold_test("tab_window_discards_keys_for_a_pane_that_was_unavailable_before_the_reply", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        admit(app, owner, hold_view(2, ALT));
        availability(app, owner, ALT, true);
        availability(app, owner, ALT, false);
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        drain(app, owner);
        assert!(rt.block_on(keys_sent(&mut peer)).iter().all(|(_, key, _)| key != "f5"), "keys survived the outage");
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
    });
}

fn split_float_view(revision: u64, focused: &str, alt_in_layer: bool) -> Value {
    let mut view = commands_view(false);
    view["revision"] = json!(revision);
    view["active_window_id"] = json!("presented");
    let shell = |id: &str| json!({"block_id": id, "flavor": "com.superlogical.terminal.shell"});
    let presented = &mut view["windows"][1];
    presented["focused_block_id"] = json!(focused);
    let (tiled, float) = if alt_in_layer {
        (
            json!({"layer_id": "presented-tiled", "kind": "tiled", "layout": {"block_id": "presented-third"},
                "blocks": [shell("presented-third")]}),
            json!({"layer_id": "presented-float", "kind": "floating", "bounds": [0.1, 0.1, 0.8, 0.8],
                "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                    "before": {"block_id": TARGET}, "after": {"block_id": ALT}}},
                "blocks": [shell(TARGET), shell(ALT)]}),
        )
    } else {
        (
            json!({"layer_id": "presented-tiled", "kind": "tiled",
                "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                    "before": {"block_id": "presented-third"}, "after": {"block_id": ALT}}},
                "blocks": [shell("presented-third"), shell(ALT)]}),
            json!({"layer_id": "presented-float", "kind": "floating", "bounds": [0.1, 0.1, 0.8, 0.8],
                "layout": {"block_id": TARGET}, "blocks": [shell(TARGET)]}),
        )
    };
    presented["layers"] = json!([tiled, float]);
    view
}

/// A pane window for a floating split of TARGET and ALT chooses ALT, and its request reaches the peer.
fn pane_window_move(owner: WindowHandle<Workspace>, app: &mut TestApp) -> TabWindow {
    let (rt, mut peer, presenter, mut messages) = app.update(|cx| {
        owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, split_float_view(1, TARGET, true));
                for block in [TARGET, ALT] {
                    reports_releases(ws, block);
                }
                ws.terminals.set_size_presenters(Default::default());
                ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":"pane.focus.right"}]}));
                let messages = start_ordered_worker(ws, &rt);
                let scope = Scope::Layer { tab: "presented".into(), layer: "presented-float".into() };
                let presenter: WindowHandle<PresenterWindow> =
                    ws.open_test_presenter_scope(scope, cx).downcast().unwrap();
                let token = ws.presenters.assigned(&ws.presenter_identity(), &float_scope_split()).unwrap();
                ws.with_surface(SurfaceKey::Presenter(token), |ws| {
                    ws.surface.stage_area = Bounds::new(point(px(0.), px(0.)), size(px(640.), px(480.)));
                });
                (rt, peer, presenter, messages)
            })
            .unwrap()
    });
    app.update(|cx| presenter.update(cx, |_, window, _| window.activate_window()).unwrap());
    app.run_until_parked();
    let surface = app.update(|cx| SurfaceKey::Presenter(presenter.read(cx).unwrap().token));
    app.update(|cx| press(presenter, cx, &binding_press()));
    app.update(|cx| admit_surface_submission(owner, cx, &rt, &mut messages));
    let focus = rt.block_on(next_input(&mut peer));
    assert_eq!(focus["method"], "session.focus_block");
    assert_eq!(focus["payload"], json!({"session_id":"fixture", "block_id":ALT}));
    assert_eq!(hold_len(app, owner, surface), Some(0), "the move starts a hold");
    TabWindow { rt, messages, peer, presenter, surface, focus }
}

fn float_scope_split() -> Scope {
    Scope::Layer { tab: "presented".into(), layer: "presented-float".into() }
}

#[::core::prelude::v1::test]
fn pane_window_discards_keys_for_a_pane_that_left_its_layer_and_returned() {
    with_hold_test("pane_window_discards_keys_for_a_pane_that_left_its_layer_and_returned", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = pane_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        admit(app, owner, split_float_view(2, ALT, false));
        admit(app, owner, split_float_view(3, ALT, true));
        paint(app, presenter);
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 3}));
        drain(app, owner);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "keys followed the pane back into the window");
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
    });
}

#[::core::prelude::v1::test]
fn pane_window_second_move_sends_no_second_request() {
    with_hold_test("pane_window_second_move_sends_no_second_request", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = pane_window_move(owner, app);
        app.update(|cx| press(presenter, cx, &binding_press()));
        pump(&rt, &mut messages, owner, app);
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        pump(&rt, &mut messages, owner, app);
        rt.block_on(expect_nothing(&mut peer));
        tab_key(app, presenter, "f5", 71, false);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "keys after the second move went to the old route");
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
    });
}

#[::core::prelude::v1::test]
fn tab_window_second_move_refuses_later_keys_with_a_notice() {
    with_hold_test("tab_window_second_move_refuses_later_keys_with_a_notice", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        app.update(|cx| press(presenter, cx, &binding_press()));
        tab_key(app, presenter, "f6", 72, false);
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT), "a refused key must say so");
        rt.block_on(expect_nothing(&mut peer));
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        admit(app, owner, hold_view(2, ALT));
        paint(app, presenter);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a refused key arrived later");
        // Once the first move settles, typing reaches the pane Rex confirmed.
        tab_key(app, presenter, "f7", 73, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f7", "press")]));
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_second_move_refuses_later_keys_with_a_notice() {
    with_hold_test("quick_terminal_second_move_refuses_later_keys_with_a_notice", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, true);
        app.update(|cx| owner.update(cx, |ws, _, cx| ws.command(Command::Focus("right"), cx)).unwrap());
        main_key(app, owner, "f6", 72, "press");
        rt.block_on(expect_nothing(&mut peer));
        assert_eq!(toast(app, owner).as_deref(), Some(KEYS_NOT_SENT), "a refused key must say so");
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 2}));
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        drain(app, owner);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a refused key arrived later");
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_keeps_refusing_after_a_paste_until_the_move_settles() {
    with_hold_test("quick_terminal_keeps_refusing_after_a_paste_until_the_move_settles", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, true);
        main_key(app, owner, "f5", 71, "press");
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        drain(app, owner);
        app.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("synthetic paste".into())));
        app.update(|cx| owner.update(cx, |ws, _, cx| ws.command(Command::Paste, cx)).unwrap());
        main_key(app, owner, "f6", 72, "press");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a key after the refused paste was sent");
        rt.block_on(refuse_request(&mut peer, &focus));
        pump(&rt, &mut messages, owner, app);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_refuses_fresh_input_until_the_reply_view_is_painted() {
    with_hold_test("quick_terminal_refuses_fresh_input_until_the_reply_view_is_painted", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, true);
        admit(app, owner, main_view(2, ALT));
        admit(app, owner, main_view(3, TARGET));
        paint_main(app, owner);
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 4}));
        age(app, owner, SurfaceKey::Main);
        drain(app, owner);
        paint_main(app, owner);
        main_key(app, owner, "f6", 72, "press");
        let sent = rt.block_on(keys_sent(&mut peer));
        assert!(sent.is_empty(), "fresh input went out before the reply's view was painted: {sent:?}");
        admit(app, owner, main_view(4, ALT));
        paint_main(app, owner);
        drain(app, owner);
        main_key(app, owner, "f7", 73, "press");
        let sent = rt.block_on(keys_sent(&mut peer));
        assert!(sent.iter().all(|(block, ..)| block == ALT), "{sent:?}");
    });
}

/// A view as Rex sends it at r47 and later, which names each block's interface.
fn wire_view(mut view: Value) -> Value {
    for window in view["windows"].as_array_mut().unwrap() {
        for layer in window["layers"].as_array_mut().unwrap() {
            for block in layer["blocks"].as_array_mut().unwrap() {
                block["ui"] = json!(["terminal"]);
            }
        }
    }
    view
}

#[::core::prelude::v1::test]
fn tab_window_does_not_take_a_read_as_the_reply_revision() {
    with_hold_test("tab_window_does_not_take_a_read_as_the_reply_revision", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        rt.block_on(async {
            answer_request(&mut peer, &focus, json!({})).await;
            let read = next_input(&mut peer).await;
            assert_eq!(read["method"], "session.view", "{read}");
            answer_request(&mut peer, &read, wire_view(hold_view(2, ALT))).await;
        });
        pump(&rt, &mut messages, owner, app);
        paint(app, presenter);
        drain(app, owner);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a read released the held keys");
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
    });
}

#[::core::prelude::v1::test]
fn tab_window_refuses_a_commit_that_no_key_typed() {
    with_hold_test("tab_window_refuses_a_commit_that_no_key_typed", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        app.update(|cx| {
            presenter
                .update(cx, |this, window, cx| {
                    this.focus.focus(window, cx);
                    terminal_keys::TEST_DOWN.set(Some(38));
                    let mut keystroke = Keystroke::parse("a").unwrap();
                    keystroke.key_char = Some("a".into());
                    this.key_down(
                        &KeyDownEvent { keystroke, is_held: false, prefer_character_input: false },
                        window,
                        cx,
                    );
                    this.replace_text_in_range(None, "xy", window, cx);
                    terminal_keys::TEST_DOWN.set(None);
                })
                .unwrap()
        });
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        admit(app, owner, hold_view(2, ALT));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "an IME commit was held and sent");
        assert_eq!(pane_notice(app, owner, surface), Some(TEXT_NOT_SENT));
    });
}

#[::core::prelude::v1::test]
fn main_choosing_the_predicted_pane_again_ends_the_hold() {
    with_hold_test("main_choosing_the_predicted_pane_again_ends_the_hold", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, false);
        main_key(app, owner, "f5", 71, "press");
        app.update(|cx| owner.update(cx, |ws, _, cx| ws.focus_pane(ALT, cx)).unwrap());
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        pump(&rt, &mut messages, owner, app);
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        drain(app, owner);
        let sent = rt.block_on(keys_sent(&mut peer));
        assert!(sent.iter().all(|(_, key, _)| key != "f5"), "keys survived the new choice: {sent:?}");
    });
}

#[::core::prelude::v1::test]
fn main_session_choice_ends_the_hold_even_if_the_switch_fails() {
    with_hold_test("main_session_choice_ends_the_hold_even_if_the_switch_fails", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, false);
        main_key(app, owner, "f5", 71, "press");
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    ws.choose_switch_target();
                    // The switch fails before the hold wakes again.
                    ws.switches.cancel_session();
                })
                .unwrap()
        });
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        pump(&rt, &mut messages, owner, app);
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        drain(app, owner);
        let sent = rt.block_on(keys_sent(&mut peer));
        assert!(sent.iter().all(|(_, key, _)| key != "f5"), "keys survived the session choice: {sent:?}");
    });
}

#[::core::prelude::v1::test]
fn tab_window_releases_count_toward_the_event_bound() {
    with_hold_test("tab_window_releases_count_toward_the_event_bound", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        for _ in 0..127 {
            tab_key(app, presenter, "f5", 71, false);
            tab_release(app, presenter, "f5", 71);
        }
        tab_key(app, presenter, "f6", 72, false);
        tab_key(app, presenter, "f8", 74, false);
        tab_release(app, presenter, "f6", 72);
        tab_release(app, presenter, "f8", 74);
        assert_eq!(pane_notice(app, owner, surface), Some(TOO_MANY));
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        admit(app, owner, hold_view(2, ALT));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

#[::core::prelude::v1::test]
fn tab_window_auto_repeat_fits_the_byte_bound() {
    with_hold_test("tab_window_auto_repeat_fits_the_byte_bound", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        for _ in 0..180 {
            tab_key(app, presenter, "f5", 71, true);
        }
        assert_eq!(pane_notice(app, owner, surface), None);
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        admit(app, owner, hold_view(2, ALT));
        let sent = rt.block_on(keys_sent(&mut peer));
        assert_eq!(sent.len(), 181);
        assert!(sent.iter().all(|(block, key, _)| block == ALT && key == "f5"));
    });
}

#[::core::prelude::v1::test]
fn tab_window_failed_move_without_keys_reports_the_usual_error() {
    with_hold_test("tab_window_failed_move_without_keys_reports_the_usual_error", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, surface, focus, .. } = tab_window_move(owner, app);
        rt.block_on(refuse_request_with(&mut peer, &focus, "busy"));
        pump(&rt, &mut messages, owner, app);
        assert_eq!(
            toast(app, owner).as_deref(),
            Some("Couldn't confirm which pane is selected. Check the pane before typing.")
        );
        assert_eq!(pane_notice(app, owner, surface), None);
    });
}

#[::core::prelude::v1::test]
fn tab_window_failed_move_with_keys_shows_one_notice() {
    with_hold_test("tab_window_failed_move_with_keys_shows_one_notice", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        rt.block_on(refuse_request_with(&mut peer, &focus, "busy"));
        pump(&rt, &mut messages, owner, app);
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
        assert_eq!(toast(app, owner), None, "the move's failure must not add a second wording");
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_discards_held_keys_across_a_reconnect() {
    with_hold_test("quick_terminal_discards_held_keys_across_a_reconnect", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, peer, listener, .. } = main_move(owner, app, true);
        main_key(app, owner, "f5", 71, "press");
        let ctl = app.update(|cx| owner.read(cx).unwrap().installed_control().unwrap().clone());
        drop(peer);
        let mut peer = rt.block_on(crate::workspace::tests::reconnect_test_peer(&listener, &ctl, true));
        pump(&rt, &mut messages, owner, app);
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None);
        assert_eq!(toast(app, owner).as_deref(), Some(KEYS_NOT_SENT));
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        drain(app, owner);
        let sent = rt.block_on(keys_sent(&mut peer));
        assert!(sent.iter().all(|(_, key, _)| key != "f5"), "a held key crossed the reconnect: {sent:?}");
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_delivers_keys_after_a_move_out_of_zoom() {
    with_hold_test("quick_terminal_delivers_keys_after_a_move_out_of_zoom", |owner, app| {
        paint_main(app, owner);
        let mut zoomed = main_view(1, TARGET);
        zoomed["windows"][1]["tiled_zoomed_block_id"] = json!(TARGET);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move_from(owner, app, true, &[], zoomed, API_REVISION);
        main_key(app, owner, "f5", 71, "press");
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 2}));
        // Rex ends the zoom when it focuses the hidden tile.
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        drain(app, owner);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press")]));
        assert_eq!(toast(app, owner), None);
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_keeps_the_reply_fence_when_the_chosen_pane_disappears() {
    with_hold_test("quick_terminal_keeps_the_reply_fence_when_the_chosen_pane_disappears", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, true);
        main_key(app, owner, "f5", 71, "press");
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 4}));
        let mut gone = without_alt(3);
        gone["active_window_id"] = json!("presented");
        admit(app, owner, gone);
        paint_main(app, owner);
        drain(app, owner);
        main_key(app, owner, "f6", 72, "press");
        let sent = rt.block_on(keys_sent(&mut peer));
        assert!(sent.is_empty(), "fresh input went out before the reply's view was painted: {sent:?}");
        admit(app, owner, main_view(4, ALT));
        paint_main(app, owner);
        drain(app, owner);
        main_key(app, owner, "f7", 73, "press");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f7", "press")]));
    });
}

/// The next request within a second, or None.
fn next_request(rt: &Runtime, peer: &mut Peer) -> Option<Value> {
    rt.block_on(async { tokio::time::timeout(std::time::Duration::from_secs(1), next_input(peer)).await.ok() })
}

#[::core::prelude::v1::test]
fn main_recovers_a_missing_reply_view_with_one_read() {
    with_hold_test("main_recovers_a_missing_reply_view_with_one_read", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, false);
        main_key(app, owner, "f5", 71, "press");
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 4}));
        age(app, owner, SurfaceKey::Main);
        drain(app, owner);
        // Choosing the predicted pane again must not keep the refusal alive.
        app.update(|cx| owner.update(cx, |ws, _, cx| ws.focus_pane(ALT, cx)).unwrap());
        drain(app, owner);
        let read = next_request(&rt, &mut peer).expect("a read for the missing view");
        assert_eq!(read["method"], "session.view", "{read}");
        rt.block_on(answer_request(&mut peer, &read, wire_view(main_view(4, ALT))));
        pump(&rt, &mut messages, owner, app);
        paint_main(app, owner);
        drain(app, owner);
        main_key(app, owner, "f7", 73, "press");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f7", "press")]));
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None);
    });
}

#[::core::prelude::v1::test]
fn tab_window_shows_the_refusal_notice_once_per_hold() {
    with_hold_test("tab_window_shows_the_refusal_notice_once_per_hold", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, .. } = tab_window_move(owner, app);
        app.update(|cx| press(presenter, cx, &binding_press()));
        tab_key(app, presenter, "f6", 72, false);
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
        app.update(|cx| {
            owner.update(cx, |ws, _, _| ws.with_surface(surface, |ws| ws.surface.pane_window_notice = None)).unwrap()
        });
        tab_key(app, presenter, "f7", 73, false);
        tab_key(app, presenter, "f8", 74, false);
        assert_eq!(pane_notice(app, owner, surface), None, "every refused key repeated the notice");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

#[::core::prelude::v1::test]
fn tab_window_paste_after_the_hold_expired_is_not_refused() {
    with_hold_test("tab_window_paste_after_the_hold_expired_is_not_refused", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, .. } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        // Rex never answers, and nothing has woken the hold since it ran out.
        age(app, owner, surface);
        app.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("synthetic paste".into())));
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
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT), "an expired hold refused the paste");
        assert_eq!(hold_len(app, owner, surface), None);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

#[::core::prelude::v1::test]
fn tab_window_earlier_key_events_take_their_usual_route_while_keys_are_held() {
    with_hold_test("tab_window_earlier_key_events_take_their_usual_route_while_keys_are_held", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } =
            tab_window_move_after(owner, app, &[("f7", 73)]);
        tab_key(app, presenter, "f5", 71, false);
        for _ in 0..300 {
            tab_key(app, presenter, "f7", 73, true);
        }
        tab_release(app, presenter, "f7", 73);
        assert_eq!(hold_len(app, owner, surface), Some(1), "only the fresh press waits");
        // The window drops repeats until its own choice is proven, as it does without a hold.
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(TARGET, "f7", "release")]));
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        admit(app, owner, hold_view(2, ALT));
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press")]));
        assert_eq!(pane_notice(app, owner, surface), None);
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_earlier_release_goes_at_once() {
    with_hold_test("quick_terminal_earlier_release_goes_at_once", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move_after(owner, app, true, &[("f7", 73)]);
        main_key(app, owner, "f5", 71, "press");
        main_key(app, owner, "f7", 73, "release");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(TARGET, "f7", "release")]));
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 2}));
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        drain(app, owner);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press")]));
    });
}

/// Rex confirms revision 4 while the Quick Terminal shows TARGET at 3, and that view never comes.
fn missing_view_read(name: &str, answer: fn(&Runtime, &mut Peer, &Value)) {
    with_hold_test(name, move |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, true);
        main_key(app, owner, "f5", 71, "press");
        admit(app, owner, main_view(2, ALT));
        admit(app, owner, main_view(3, TARGET));
        paint_main(app, owner);
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 4}));
        age_by(app, owner, SurfaceKey::Main, RECOVERY_AFTER);
        drain(app, owner);
        let read = next_request(&rt, &mut peer).expect("a read for the missing view");
        assert_eq!(read["method"], "session.view", "{read}");
        answer(&rt, &mut peer, &read);
        pump(&rt, &mut messages, owner, app);
        paint_main(app, owner);
        main_key(app, owner, "f6", 72, "press");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "fresh input reached a pane Rex didn't confirm");
        // The deadline doesn't end a refusal while the confirmed revision is still missing.
        age(app, owner, SurfaceKey::Main);
        drain(app, owner);
        main_key(app, owner, "f7", 73, "press");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "fresh input went out after the deadline");
        assert_refusing(app, owner, SurfaceKey::Main);
        assert!(next_request(&rt, &mut peer).is_none(), "the move or the read was sent again");
        admit(app, owner, main_view(4, ALT));
        paint_main(app, owner);
        drain(app, owner);
        main_key(app, owner, "f8", 74, "press");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f8", "press")]));
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_keeps_refusing_after_a_failed_read() {
    missing_view_read("quick_terminal_keeps_refusing_after_a_failed_read", |rt, peer, read| {
        rt.block_on(refuse_request_with(peer, read, "busy"));
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_keeps_refusing_after_a_read_of_an_older_view() {
    missing_view_read("quick_terminal_keeps_refusing_after_a_read_of_an_older_view", |rt, peer, read| {
        rt.block_on(answer_request(peer, read, wire_view(main_view(3, TARGET))));
    });
}

#[::core::prelude::v1::test]
fn tab_window_keeps_refusing_while_the_reply_view_is_missing() {
    with_hold_test("tab_window_keeps_refusing_while_the_reply_view_is_missing", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 4}));
        age_by(app, owner, surface, RECOVERY_AFTER);
        drain(app, owner);
        let read = next_request(&rt, &mut peer).expect("a read for the missing view");
        assert_eq!(read["method"], "session.view", "{read}");
        // The read is still out when the deadline passes.
        age(app, owner, surface);
        drain(app, owner);
        assert_refusing(app, owner, surface);
        tab_key(app, presenter, "f6", 72, false);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "fresh input went out before the reply's view came");
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
        assert!(next_request(&rt, &mut peer).is_none(), "the move or the read was sent again");
        admit(app, owner, hold_view(4, ALT));
        paint(app, presenter);
        tab_key(app, presenter, "f7", 73, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f7", "press")]));
        assert_eq!(hold_len(app, owner, surface), None);
    });
}

#[::core::prelude::v1::test]
fn tab_window_deadline_ends_a_hold_rex_never_answered() {
    with_hold_test("tab_window_deadline_ends_a_hold_rex_never_answered", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, .. } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        age(app, owner, surface);
        drain(app, owner);
        assert_eq!(hold_len(app, owner, surface), None, "without a reply, typing goes back to the usual route");
        assert_eq!(pane_notice(app, owner, surface), Some(KEYS_NOT_SENT));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
    });
}

#[::core::prelude::v1::test]
fn tab_window_refusal_without_a_reply_ends_at_the_deadline() {
    with_hold_test("tab_window_refusal_without_a_reply_ends_at_the_deadline", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, .. } = tab_window_move(owner, app);
        app.update(|cx| press(presenter, cx, &binding_press()));
        assert_refusing(app, owner, surface);
        age(app, owner, surface);
        drain(app, owner);
        assert_eq!(hold_len(app, owner, surface), None);
        rt.block_on(expect_nothing(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_refusal_ends_on_a_reconnect() {
    with_hold_test("quick_terminal_refusal_ends_on_a_reconnect", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, listener } = main_move(owner, app, true);
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 4}));
        age(app, owner, SurfaceKey::Main);
        drain(app, owner);
        main_key(app, owner, "f6", 72, "press");
        assert_refusing(app, owner, SurfaceKey::Main);
        let ctl = app.update(|cx| owner.read(cx).unwrap().installed_control().unwrap().clone());
        drop(peer);
        let _peer = rt.block_on(crate::workspace::tests::reconnect_test_peer(&listener, &ctl, true));
        pump(&rt, &mut messages, owner, app);
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None, "a reconnect clears the refusal");
    });
}

/// Hands the window every message the worker sent, without draining holds itself.
fn pump_messages(
    rt: &Runtime,
    messages: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>,
    owner: WindowHandle<Workspace>,
    app: &mut TestApp,
) {
    while let Some(msg) = rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_millis(300), messages.recv()).await.ok().flatten()
    }) {
        app.update(|cx| owner.update(cx, |ws, _, cx| ws.on_msg(msg, cx)).unwrap());
    }
}

fn publish_clear(app: &mut TestApp, owner: WindowHandle<Workspace>) {
    let list = json!({"creators": [{"name": "com.superlogical.terminal", "api": {"methods": {
        "clear": {"actions": [{"name": "clear", "title": "Clear Terminal"}]}}}}]});
    app.update(|cx| {
        owner
            .update(cx, |ws, _, _| {
                let read = ws.creators.ensure_fetch(ws.accepted_epoch(), ws.current_control_revision().unwrap());
                assert!(ws.creators.finish(read.unwrap(), Some(1), Ok(list)).applied);
            })
            .unwrap()
    });
}

fn run_clear(app: &mut TestApp, owner: WindowHandle<Workspace>) {
    let origin = crate::workspace::script_actions::ActionOrigin::Key(None);
    app.update(|cx| {
        owner
            .update(cx, |ws, window, cx| {
                ws.run_action("com.superlogical.terminal.clear", None, origin, false, window, cx);
            })
            .unwrap()
    });
}

/// Rex has focused ALT at 2 and TARGET at 3, so the window shows TARGET; the move's own view comes later.
fn main_move_past_alt(owner: WindowHandle<Workspace>, app: &mut TestApp, quick: bool) -> MainMove {
    main_move_past_alt_at(owner, app, quick, API_REVISION)
}

fn main_move_past_alt_at(
    owner: WindowHandle<Workspace>,
    app: &mut TestApp,
    quick: bool,
    revision: u64,
) -> MainMove {
    paint_main(app, owner);
    let main = main_move_from(owner, app, quick, &[], main_view(1, TARGET), revision);
    admit(app, owner, main_view(2, ALT));
    admit(app, owner, main_view(3, TARGET));
    paint_main(app, owner);
    main
}

#[::core::prelude::v1::test]
fn quick_terminal_second_refused_move_keeps_the_revision_floor() {
    with_hold_test("quick_terminal_second_refused_move_keeps_the_revision_floor", |owner, app| {
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move_past_alt(owner, app, true);
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 4}));
        app.update(|cx| owner.update(cx, |ws, _, cx| ws.command(Command::Focus("right"), cx)).unwrap());
        app.update(|cx| admit_surface_submission(owner, cx, &rt, &mut messages));
        let second = rt.block_on(next_input(&mut peer));
        assert_eq!(second["method"], "session.focus_block", "{second}");
        rt.block_on(refuse_request_with(&mut peer, &second, "busy"));
        pump(&rt, &mut messages, owner, app);
        main_key(app, owner, "f6", 72, "press");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "the refused second move dropped revision 4");
        admit(app, owner, main_view(4, ALT));
        paint_main(app, owner);
        drain(app, owner);
        main_key(app, owner, "f7", 73, "press");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f7", "press")]));
    });
}

#[::core::prelude::v1::test]
fn main_failed_session_switch_keeps_the_revision_floor() {
    with_hold_test("main_failed_session_switch_keeps_the_revision_floor", |owner, app| {
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move_past_alt(owner, app, false);
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 4}));
        app.update(|cx| {
            owner
                .update(cx, |ws, _, cx| {
                    ws.switches.begin_session(ws.navigation).unwrap();
                    assert!(ws.is_switching());
                    ws.drain_directional_holds(cx);
                    ws.switches.cancel_session();
                })
                .unwrap()
        });
        drain(app, owner);
        main_key(app, owner, "f6", 72, "press");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a failed switch dropped revision 4");
    });
}

#[::core::prelude::v1::test]
fn main_forwarded_binding_waits_for_the_revision_floor() {
    with_hold_test("main_forwarded_binding_waits_for_the_revision_floor", |owner, app| {
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move_past_alt(owner, app, false);
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}))
                })
                .unwrap()
        });
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 4}));
        main_key(app, owner, "alt-f6", 72, "press");
        pump(&rt, &mut messages, owner, app);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a forwarded key went to the pane Rex left");
    });
}

fn binding_deferred_before_the_floor_waits_for_it(name: &str, quick: bool) {
    with_hold_test(name, move |owner, app| {
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move_past_alt(owner, app, quick);
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}))
                })
                .unwrap()
        });
        age(app, owner, SurfaceKey::Main);
        drain(app, owner);
        main_key(app, owner, "alt-f6", 72, "press");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "the binding waits behind the move");
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 4})));
        // The worker takes the reply first, so the window has its floor when the binding's release arrives.
        rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(200)).await });
        app.run_until_parked();
        pump(&rt, &mut messages, owner, app);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a deferred binding went to the pane Rex left");
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_binding_deferred_before_the_floor_waits_for_it() {
    binding_deferred_before_the_floor_waits_for_it(
        "quick_terminal_binding_deferred_before_the_floor_waits_for_it",
        true,
    );
}

#[::core::prelude::v1::test]
fn main_binding_deferred_before_the_floor_waits_for_it() {
    binding_deferred_before_the_floor_waits_for_it("main_binding_deferred_before_the_floor_waits_for_it", false);
}

#[::core::prelude::v1::test]
fn quick_terminal_composition_below_the_floor_commits_nowhere() {
    with_hold_test("quick_terminal_composition_below_the_floor_commits_nowhere", |owner, app| {
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move_past_alt(owner, app, true);
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 4}));
        age(app, owner, SurfaceKey::Main);
        drain(app, owner);
        app.update(|cx| {
            owner.update(cx, |ws, window, cx| ws.replace_and_mark_text_in_range(None, "´", None, window, cx)).unwrap()
        });
        admit(app, owner, main_view(4, ALT));
        paint_main(app, owner);
        drain(app, owner);
        app.update(|cx| owner.update(cx, |ws, window, cx| ws.replace_text_in_range(None, "é", window, cx)).unwrap());
        assert_eq!(
            rt.block_on(keys_sent(&mut peer)),
            key_list(&[]),
            "a composition started below the floor reached a pane"
        );
    });
}

fn late_reply_raises_the_revision_floor(name: &str, revision: u64) {
    with_hold_test(name, |owner, app| {
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move_past_alt_at(owner, app, true, revision);
        age(app, owner, SurfaceKey::Main);
        drain(app, owner);
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None, "an unanswered hold ends at the deadline");
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 4})));
        pump(&rt, &mut messages, owner, app);
        publish_clear(app, owner);
        let press_f6 = |app: &mut TestApp| main_key(app, owner, "f6", 72, "press");
        for refused in [&press_f6 as &dyn Fn(&mut TestApp), &|app| run_clear(app, owner)] {
            app.update(|cx| owner.update(cx, |ws, _, _| ws.toast = None).unwrap());
            refused(app);
            pump(&rt, &mut messages, owner, app);
            assert_eq!(toast(app, owner).as_deref(), Some(KEYS_NOT_SENT));
        }
        let sent = rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_millis(150), next_input(&mut peer)).await
        });
        assert!(sent.is_err(), "input after the late reply went to the pane Rex left: {sent:?}");
        admit(app, owner, main_view(4, ALT));
        paint_main(app, owner);
        drain(app, owner);
        main_key(app, owner, "f7", 73, "press");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f7", "press")]));
        run_clear(app, owner);
        let expected = if revision < 70 {
            json!({"session_id": "fixture", "block_id": ALT, "method": "clear"})
        } else {
            app.update(|cx| admit_surface_submission(owner, cx, &rt, &mut messages));
            json!({"session_id": "fixture", "block_id": ALT, "action": "com.superlogical.terminal.clear", "origin": "key"})
        };
        let call = rt.block_on(next_input(&mut peer));
        assert_eq!(call["payload"], expected, "{call}");
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_late_reply_raises_the_revision_floor() {
    late_reply_raises_the_revision_floor("quick_terminal_late_reply_raises_the_revision_floor", API_REVISION);
}

#[::core::prelude::v1::test]
fn quick_terminal_late_reply_raises_the_floor_for_a_direct_call() {
    late_reply_raises_the_revision_floor("quick_terminal_late_reply_raises_the_floor_for_a_direct_call", 69);
}

#[::core::prelude::v1::test]
fn tab_window_reply_after_the_read_time_wakes_the_hold() {
    with_hold_test("tab_window_reply_after_the_read_time_wakes_the_hold", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, focus, .. } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        admit(app, owner, hold_view(2, ALT));
        paint(app, presenter);
        // Real time, so the hold's own timer has already fired and only the reply can wake it.
        std::thread::sleep(RECOVERY_AFTER + std::time::Duration::from_millis(200));
        pump_messages(&rt, &mut messages, owner, app);
        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        pump_messages(&rt, &mut messages, owner, app);
        app.run_until_parked();
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press")]));
    });
}
