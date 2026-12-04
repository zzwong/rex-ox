use super::super::{
    test_peer::Peer,
    tests::{key, no_request, prefix, received_key},
};
use super::*;
use tokio::sync::mpsc;

fn view() -> Value {
    json!({
        "session_id": "s", "active_window_id": "main", "revision": 7,
        "windows": [
            {"window_id": "main", "label": "Source", "focused_block_id": "a", "layers": [
                {"kind": "tiled", "layout": {"split": {"direction": "horizontal", "ratio": 0.8,
                    "before": {"block_id": "a"},
                    "after": {"split": {"direction": "horizontal", "ratio": 0.2,
                        "before": {"block_id": "b"}, "after": {"block_id": "c"}}}}},
                 "blocks": [{"block_id": "a", "flavor":"fixture", "owner":"other"},
                            {"block_id": "b", "label": "Logs", "flavor":"fixture", "owner":"other"},
                            {"block_id": "c", "label": "Build", "flavor":"fixture", "owner":"other"}]},
                {"kind": "floating", "blocks": [{"block_id":"f", "flavor":"fixture", "owner":"other"}]}
            ]},
            {"window_id": "other", "label": "Dépôt", "focused_block_id": "d", "layers": [
                {"kind":"tiled", "layout":{"block_id": "d"}, "blocks":[
                    {"block_id":"d", "label":"Logs", "flavor":"fixture", "owner":"other"}]}
            ]},
            {"window_id": "zoomed", "zoomed_block_id": "z", "layers": [
                {"kind":"tiled", "layout":{"block_id": "z"}, "blocks":[
                    {"block_id":"z", "flavor":"fixture", "owner":"other"}]}
            ]}
        ]
    })
}

async fn fixture(shown: Value) -> (App, Peer, mpsc::UnboundedReceiver<AppMsg>) {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 20, false));
    let (ctl, _) = connected.unwrap();
    let (data_tx, _) = rex_core::stream::bounded_channel();
    let (msg_tx, msgs) = mpsc::unbounded_channel();
    let mut app = App::new(endpoint, ctl, "s".into(), (1, shown), (80, 24), data_tx, msg_tx);
    paint(&mut app);
    (app, peer, msgs)
}

fn paint(app: &mut App) {
    app.render_to(&mut Vec::new()).unwrap();
}

fn command(app: &mut App, key_code: char) {
    prefix(app);
    key(app, KeyCode::Char(key_code), KeyModifiers::NONE);
}

fn enter(app: &mut App) {
    key(app, KeyCode::Enter, KeyModifiers::NONE);
}

async fn authorize(peer: &mut Peer, method: &str, fresh: Value) {
    let help = peer.next().await;
    assert_eq!(help["method"], "help.all");
    peer.answer(&help, json!({"methods": [{"name": method}]})).await;
    let request = peer.next().await;
    assert_eq!(request["method"], "session.view");
    assert_eq!(request["payload"], json!({"session_id": "s"}));
    peer.answer(&request, fresh).await;
}

async fn refresh(peer: &mut Peer, fresh: Value) {
    let request = peer.next().await;
    assert_eq!(request["method"], "session.view");
    peer.answer(&request, fresh).await;
}

async fn completed(msgs: &mut mpsc::UnboundedReceiver<AppMsg>) -> Completion {
    let Some(AppMsg::Rearranged(result)) = msgs.recv().await else { panic!("missing layout reply") };
    result
}

#[tokio::test]
async fn move_uses_the_painted_selection_and_refuses_to_repeat_a_failed_move() {
    let (mut app, mut peer, mut msgs) = fixture(view()).await;
    command(&mut app, 'M');
    enter(&mut app);
    no_request(&mut peer).await;
    paint(&mut app);
    let old_enter = received_key(&app.painted_input, KeyCode::Enter, KeyModifiers::NONE);
    for c in "DÉPÔT logs".chars() {
        key(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
    }
    key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    paint(&mut app);
    app.on_input(old_enter);
    no_request(&mut peer).await;
    enter(&mut app);

    authorize(&mut peer, MOVE, view()).await;
    let request = peer.next().await;
    assert_eq!(request["method"], MOVE);
    assert_eq!(
        request["payload"],
        json!({
            "session_id": "s", "block_id": "a", "anchor_block_id": "d",
            "direction": "vertical", "side": "after", "ratio": 0.5
        })
    );
    peer.send(json!({"type": "response", "id": request["id"], "error": {"code":"not_found","message":"gone"}})).await;
    refresh(&mut peer, view()).await;
    let result = completed(&mut msgs).await;
    assert!(result.status.contains("refused"));
    assert_eq!(result.view, Some(view()));
    no_request(&mut peer).await;
}

#[tokio::test]
async fn swap_targets_the_other_tiled_pane_and_rejects_a_replaced_selection() {
    for stale in [false, true] {
        let (mut app, mut peer, mut msgs) = fixture(view()).await;
        command(&mut app, 'w');
        paint(&mut app);
        enter(&mut app);
        let mut fresh = view();
        if stale {
            fresh["windows"][0]["layers"][0]["layout"]["split"]["ratio"] = json!(0.3);
            fresh["revision"] = json!(8);
        }
        authorize(&mut peer, SWAP, fresh.clone()).await;
        if !stale {
            let request = peer.next().await;
            assert_eq!(request["method"], SWAP);
            assert_eq!(request["payload"], json!({"session_id": "s", "block_id": "a", "other_block_id": "b"}));
            peer.answer(&request, json!({"revision": 8})).await;
            fresh["revision"] = json!(8);
            fresh["windows"][0]["layers"][0]["layout"]["split"]["before"]["block_id"] = json!("b");
            fresh["windows"][0]["layers"][0]["layout"]["split"]["after"]["split"]["before"]["block_id"] = json!("a");
            refresh(&mut peer, fresh.clone()).await;
        }
        let result = completed(&mut msgs).await;
        assert_eq!(result.status, if stale { STALE } else { "Panes swapped." });
        assert_eq!(result.view, Some(fresh));
        no_request(&mut peer).await;
    }
}

#[tokio::test]
async fn balance_targets_nested_splits_and_stops_if_the_layout_changes() {
    for concurrent in [false, true] {
        let (mut app, mut peer, mut msgs) = fixture(view()).await;
        command(&mut app, 'B');
        authorize(&mut peer, BALANCE, view()).await;
        let request = peer.next().await;
        assert_eq!(request["method"], BALANCE);
        assert_eq!(
            request["payload"],
            json!({
                "session_id":"s", "direction":"horizontal", "before_block_id":"a", "after_block_id":"b", "ratio":1.0/3.0,
            })
        );
        peer.answer(&request, json!({"revision":8})).await;
        let mut fresh = view();
        fresh["revision"] = if concurrent { json!(9) } else { json!(8) };
        fresh["windows"][0]["layers"][0]["layout"]["split"]["ratio"] = json!(1.0 / 3.0);
        refresh(&mut peer, fresh.clone()).await;

        if !concurrent {
            let request = peer.next().await;
            assert_eq!(request["method"], BALANCE);
            assert_eq!(
                request["payload"],
                json!({
                    "session_id":"s", "direction":"horizontal", "before_block_id":"b", "after_block_id":"c", "ratio":0.5,
                })
            );
            peer.answer(&request, json!({"revision":9})).await;
            fresh["revision"] = json!(9);
            fresh["windows"][0]["layers"][0]["layout"]["split"]["after"]["split"]["ratio"] = json!(0.5);
            refresh(&mut peer, fresh.clone()).await;
        }
        let result = completed(&mut msgs).await;
        assert_eq!(
            result.status,
            if concurrent { "Layout changed while balancing. Check the layout." } else { "Splits balanced." }
        );
        app.finish_rearrangement(result);
        assert_eq!(app.attachment.raw_view(), &fresh);
        no_request(&mut peer).await;
    }
}

#[tokio::test]
async fn targets_exclude_the_source_floats_and_zoomed_windows() {
    let shown = view();
    let session = SessionView::of(&shown);
    let targets = |action| tiles(session, "main", "a", action).into_iter().map(|row| row.block).collect::<Vec<_>>();
    assert_eq!(targets(Action::Swap), ["b", "c"]);
    assert_eq!(targets(Action::Move), ["b", "c", "d"]);

    let (mut app, mut peer, _) = fixture(shown).await;
    command(&mut app, 'M');
    paint(&mut app);
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    enter(&mut app);
    no_request(&mut peer).await;
    let mut incoming = view();
    incoming["windows"][0]["tiled_zoomed_block_id"] = json!("a");
    app.on_view(1, incoming);
    paint(&mut app);
    command(&mut app, 'B');
    assert!(app.status.as_deref().unwrap().contains("Restore"));
    no_request(&mut peer).await;
}
