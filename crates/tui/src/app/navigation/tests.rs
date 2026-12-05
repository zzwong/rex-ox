use super::*;
use crate::app::{
    test_peer::Peer,
    tests::{key, no_request, prefix, recovery_fixture},
};

fn view(session: &str, tab: &str, pane: &str) -> Value {
    json!({
        "session_id": session, "revision": 5, "active_window_id": tab,
        "windows": [{"window_id": tab, "focused_block_id": pane, "layers": [{
            "kind": "tiled", "layout": {"block_id": pane},
            "blocks": [{"block_id": pane, "owner": "fixture", "flavor": "org.example.fixture"}],
        }]}],
    })
}

fn reverse_reply(cursor: u64, session: &str, tab: &str, pane: &str) -> Value {
    json!({"reversed": true, "cursor": cursor, "session_id": session, "window_id": tab, "block_id": pane})
}

fn select_history(app: &mut App, command: char) {
    prefix(app);
    key(app, KeyCode::Char(command), KeyModifiers::SHIFT);
}

async fn request(peer: &mut Peer, method: &str, payload: Value) -> Value {
    let req = peer.next().await;
    assert_eq!(req["method"], method, "{req}");
    assert_eq!(req["payload"], payload);
    req
}

async fn answer(peer: &mut Peer, method: &str, payload: Value, reply: Value) {
    let req = request(peer, method, payload).await;
    peer.answer(&req, reply).await;
}

async fn deliver(app: &mut App, msgs: &mut mpsc::UnboundedReceiver<AppMsg>) {
    app.on_msg(msgs.recv().await.unwrap());
}

async fn fixture() -> (App, mpsc::UnboundedReceiver<AppMsg>, Peer) {
    let (mut app, msgs, peer, _, _) = recovery_fixture().await;
    app.on_view(1, view("s", "start", "start-pane"));
    app.render_to(&mut Vec::new()).unwrap();
    (app, msgs, peer)
}

#[tokio::test]
async fn a_pending_navigation_defers_the_shown_view_but_keeps_its_watermark() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer) = fixture().await;
        select_history(&mut app, '<');
        request(&mut peer, "focus_history.reverse", json!({})).await;
        let epoch = app.display.epoch();
        let mut newer = view("s", "changed", "changed-pane");
        newer["revision"] = json!(7);
        app.on_msg(AppMsg::View { connection: 1, session_id: "s".into(), view: Some(newer.clone()) });
        assert_eq!(app.attachment.session(), "s");
        assert!(app.attachment.accepted_on(1));
        assert_eq!(app.attachment.revision(), 5);
        assert_eq!(app.display.epoch(), epoch);
        assert_eq!(app.focused_block().as_deref(), Some("start-pane"));
        assert!(app.attachment.newer_announced("s", 5));
        no_request(&mut peer).await;
        app.reset_navigation();
        answer(&mut peer, "session.view", json!({"session_id":"s"}), newer).await;
        deliver(&mut app, &mut msgs).await;
        assert_eq!(app.attachment.revision(), 7);
        assert_eq!(app.display.epoch(), epoch + 1);
        assert_eq!(app.focused_block().as_deref(), Some("changed-pane"));
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn back_adopts_the_server_destination_and_forward_replays_the_exact_pane() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer) = fixture().await;
        select_history(&mut app, '<');
        let reverse = request(&mut peer, "focus_history.reverse", json!({})).await;
        app.on_msg(AppMsg::View {
            connection: 1,
            session_id: "s".into(),
            view: Some(view("s", "changed", "changed-pane")),
        });
        assert_eq!(app.focused_block().as_deref(), Some("start-pane"));
        peer.answer(&reverse, reverse_reply(7, "other", "older", "old-pane")).await;
        deliver(&mut app, &mut msgs).await;

        let old = view("other", "older", "old-pane");
        answer(&mut peer, "session.attach", json!({"session_id":"other"}), json!({"view":old})).await;
        deliver(&mut app, &mut msgs).await;
        answer(&mut peer, "session.view", json!({"session_id":"other"}), old).await;
        deliver(&mut app, &mut msgs).await;
        assert_eq!(app.attachment.session(), "other");
        assert_eq!(app.focused_block().as_deref(), Some("old-pane"));
        answer(&mut peer, "session.detach", json!({"session_id":"s"}), json!({})).await;
        deliver(&mut app, &mut msgs).await;
        app.render_to(&mut Vec::new()).unwrap();

        select_history(&mut app, '>');
        let start = view("s", "start", "start-pane");
        answer(&mut peer, "session.attach", json!({"session_id":"s"}), json!({"view":start})).await;
        deliver(&mut app, &mut msgs).await;
        answer(&mut peer, "session.focus_block", json!({"session_id":"s","block_id":"start-pane"}), json!({})).await;
        answer(&mut peer, "session.view", json!({"session_id":"s"}), start).await;
        deliver(&mut app, &mut msgs).await;
        assert_eq!(app.attachment.session(), "s");
        assert_eq!(app.focused_block().as_deref(), Some("start-pane"));
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn input_follows_the_painted_history_landing_when_a_peer_moves_focus() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer) = fixture().await;
        let mut landing = view("s", "older", "old-pane");
        landing["windows"][0]["layers"][0]["blocks"][0] =
            json!({"block_id":"old-pane", "owner":"peer", "flavor":"com.superlogical.terminal.shell"});
        landing["windows"].as_array_mut().unwrap().push(app.attachment.raw_view()["windows"][0].clone());
        let mut initial = landing.clone();
        initial["active_window_id"] = json!("start");
        let mut changed = initial.clone();
        changed["revision"] = json!(6);
        changed["windows"][1]["layers"][0]["blocks"][0]["flavor"] = json!("com.superlogical.terminal.shell");

        app.on_view(1, initial);
        answer(
            &mut peer,
            "block.method",
            json!({"session_id":"s", "block_id":"old-pane", "method":"program_status", "args":{}}),
            json!({"records":[]}),
        )
        .await;
        deliver(&mut app, &mut msgs).await;

        select_history(&mut app, '<');
        answer(&mut peer, "focus_history.reverse", json!({}), reverse_reply(7, "s", "older", "old-pane")).await;
        deliver(&mut app, &mut msgs).await;
        answer(&mut peer, "session.view", json!({"session_id":"s"}), json!({"view":landing})).await;
        deliver(&mut app, &mut msgs).await;
        assert_eq!(app.focused_block().as_deref(), Some("old-pane"));
        key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        no_request(&mut peer).await;

        app.render_to(&mut Vec::new()).unwrap();
        answer(
            &mut peer,
            "session.own_block",
            json!({"session_id":"s", "block_ids":["old-pane"], "mode":"take"}),
            json!({}),
        )
        .await;
        let resize = peer.next().await;
        assert_eq!(resize["method"], "block.method");
        assert_eq!(resize["payload"]["method"], "resize");
        let stream = peer.next().await;
        assert_eq!(stream["method"], "data.connect");
        assert_eq!(stream["payload"]["block_id"], "old-pane");
        app.on_view(1, changed);
        assert_eq!(app.focused_block().as_deref(), Some("start-pane"));
        answer(
            &mut peer,
            "block.method",
            json!({"session_id":"s", "block_id":"start-pane", "method":"program_status", "args":{}}),
            json!({"records":[]}),
        )
        .await;
        key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        let key = peer.next().await;
        assert_eq!(key["method"], "client.key");
        assert_eq!(key["payload"]["session_id"], "s");
        assert_eq!(key["payload"]["block_id"], "old-pane");
        assert_eq!(key["payload"]["key"]["text"], "x");
        peer.answer(&key, json!({})).await;

        app.paste("paste".into(), app.display.target().connection());
        let paste = peer.next().await;
        assert_eq!(paste["method"], "block.method");
        assert_eq!(paste["payload"]["method"], "write");
        assert_eq!(paste["payload"]["session_id"], "s");
        assert_eq!(paste["payload"]["block_id"], "old-pane");
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn empty_history_and_missing_targets_do_not_create_panes() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer) = fixture().await;
        select_history(&mut app, '>');
        assert_eq!(app.status.as_deref(), Some("Nowhere to go forward to"));
        no_request(&mut peer).await;

        select_history(&mut app, '<');
        answer(&mut peer, "focus_history.reverse", json!({}), reverse_reply(7, "s", "closed-tab", "closed-pane")).await;
        deliver(&mut app, &mut msgs).await;
        answer(&mut peer, "session.view", json!({"session_id":"s"}), view("s", "start", "start-pane")).await;
        deliver(&mut app, &mut msgs).await;
        answer(&mut peer, "focus_history.reverse", json!({"cursor":7}), json!({"reversed":false})).await;
        deliver(&mut app, &mut msgs).await;
        assert_eq!(app.status.as_deref(), Some("Nowhere to go back to"));
        assert_eq!(app.focused_block().as_deref(), Some("start-pane"));
        no_request(&mut peer).await;
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn delayed_back_cannot_override_a_newer_session_choice() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for attached_late in [false, true] {
            let (mut app, mut msgs, mut peer) = fixture().await;
            select_history(&mut app, '<');
            let reverse = request(&mut peer, "focus_history.reverse", json!({})).await;
            let landing = reverse_reply(7, "other", "older", "old-pane");
            let delayed = if attached_late {
                peer.answer(&reverse, landing).await;
                deliver(&mut app, &mut msgs).await;
                request(&mut peer, "session.attach", json!({"session_id":"other"})).await
            } else {
                reverse
            };

            app.switch_from_picker("chosen".into(), 1, Some(1));
            let chosen = view("chosen", "chosen-tab", "chosen-pane");
            answer(&mut peer, "session.attach", json!({"session_id":"chosen"}), json!({"view":chosen})).await;
            deliver(&mut app, &mut msgs).await;
            answer(&mut peer, "session.detach", json!({"session_id":"s"}), json!({})).await;
            deliver(&mut app, &mut msgs).await;

            if attached_late {
                peer.answer(&delayed, json!({"view":view("other", "older", "old-pane")})).await;
                deliver(&mut app, &mut msgs).await;
                answer(
                    &mut peer,
                    "client.list",
                    json!({}),
                    json!({
                        "clients":[{"client_id":"fixture","session_ids":["chosen","other"]}]
                    }),
                )
                .await;
                deliver(&mut app, &mut msgs).await;
                answer(&mut peer, "session.detach", json!({"session_id":"other"}), json!({})).await;
                deliver(&mut app, &mut msgs).await;
            } else {
                peer.answer(&delayed, reverse_reply(7, "other", "older", "old-pane")).await;
                deliver(&mut app, &mut msgs).await;
            }
            assert_eq!(app.attachment.session(), "chosen");
            assert_eq!(app.focused_block().as_deref(), Some("chosen-pane"));
            assert!(!app.navigation.walk.can_forward());
            no_request(&mut peer).await;
            app.attachment.control().close();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn forward_waits_for_the_detach_of_its_destination_and_any_detach_reply_wakes_it() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for reply in ["answered", "stale then answered", "timed out"] {
            let (mut app, mut msgs, mut peer) = fixture().await;
            select_history(&mut app, '<');
            let cleanup = app.attach_attempts.selection_serial();
            answer(&mut peer, "focus_history.reverse", json!({}), reverse_reply(7, "other", "older", "old-pane")).await;
            deliver(&mut app, &mut msgs).await;
            let old = view("other", "older", "old-pane");
            answer(&mut peer, "session.attach", json!({"session_id":"other"}), json!({"view":old})).await;
            deliver(&mut app, &mut msgs).await;
            answer(&mut peer, "session.view", json!({"session_id":"other"}), old).await;
            deliver(&mut app, &mut msgs).await;
            assert_eq!(app.attachment.session(), "other");
            let detach = request(&mut peer, "session.detach", json!({"session_id":"s"})).await;
            app.render_to(&mut Vec::new()).unwrap();

            select_history(&mut app, '>');
            no_request(&mut peer).await;
            if reply == "timed out" {
                let result = Err(control::Unanswered { waited: Duration::from_secs(15) }.into());
                app.on_msg(AppMsg::AttachmentDetached { connection: 1, seq: cleanup, session_id: "s".into(), result });
                assert_eq!(app.status.as_deref(), Some(DETACH_UNRESOLVED));
                request(&mut peer, "session.view", json!({"session_id":"other"})).await;
                no_request(&mut peer).await;
            } else {
                if reply == "stale then answered" {
                    let stale = cleanup + 100;
                    let result = Ok(json!({}));
                    app.on_msg(AppMsg::AttachmentDetached {
                        connection: 1,
                        seq: stale,
                        session_id: "s".into(),
                        result,
                    });
                    no_request(&mut peer).await;
                }
                peer.answer(&detach, json!({})).await;
                deliver(&mut app, &mut msgs).await;
                request(&mut peer, "session.attach", json!({"session_id":"s"})).await;
            }
            app.attachment.control().close();
        }
    })
    .await
    .unwrap();
}
