use std::{future::Future, time::Duration};

use futures::{SinkExt, StreamExt};
use gpui_kit::{
    App, AppContext, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point,
    WindowHandle, point, px,
};
use rex_core::{
    control::{self, Control, Event},
    session::FocusRequest,
};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};
use tokio_tungstenite::tungstenite::Message;

use super::{TestPeer, accept_test_peer, connect_test_peer, test_control_peer};
use crate::{
    attachments::Attachments,
    closing::{ImplicitEnd, UndoableClose},
    drag_resize::{DragUpdate, Geometry, Gesture, Preview, Target},
    settings::LastTabClosing,
    workspace::{
        Drag, FocusCompletion, FocusOrder, Msg, Ordered, Workspace,
        ordered_queue::{self, OrderedRx, OrderedTx, run_ordered},
        pane_focus::FocusCall,
    },
};

mod float_edges;
mod float_window;

const CONTROL_ID: u64 = 17;
const SESSION: &str = "s";

fn geometry(float: bool, position: f64) -> Geometry {
    if float { Geometry::BoundsFractions([position, 0.18, 0.2, 0.3]) } else { Geometry::Ratio(position) }
}

fn update(generation: u64, gesture: &Gesture, sample: u64, geometry: Geometry) -> DragUpdate {
    let target = match geometry {
        Geometry::BoundsFractions(_) => Target::Layer("float".into()),
        Geometry::Ratio(_) => Target::Split {
            layer: "base".into(),
            direction: "horizontal",
            before: "left".into(),
            after: "right".into(),
        },
    };
    DragUpdate {
        generation,
        session: SESSION.into(),
        window: "w".into(),
        target,
        gesture: gesture.clone(),
        sample,
        geometry,
    }
}

fn resize_payload(geometry: Geometry) -> (&'static str, Value) {
    match geometry {
        Geometry::BoundsFractions(bounds) => {
            ("session.resize_layer", json!({"session_id":SESSION, "layer_id":"float", "bounds":bounds}))
        }
        Geometry::Ratio(ratio) => (
            "session.resize_pane",
            json!({"session_id":SESSION, "direction":"horizontal", "before_block_id":"left", "after_block_id":"right", "ratio":ratio}),
        ),
    }
}

fn ordinary(method: &str, payload: Value) -> Ordered {
    Ordered::Call(method.into(), payload)
}

fn close(generation: u64) -> Ordered {
    Ordered::Close(
        UndoableClose::new(
            "session.close_window",
            json!({"session_id":SESSION, "window_id":"w"}),
            generation,
            ImplicitEnd::new(LastTabClosing::KeepSession),
        ),
        None,
    )
}

fn submit(tx: &OrderedTx, preview: &mut Preview, generation: u64, sample: u64) -> bool {
    if !preview.should_submit(tx.serial()) {
        return false;
    }
    tx.send(Ordered::DragResize(update(generation, &preview.gesture, sample, preview.geometry))).unwrap();
    preview.submitted(sample, tx.serial());
    true
}

async fn bounded<T>(f: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), f).await.expect("ordered worker fixture timed out")
}

fn start(ctl: &Control, attachments: Attachments) -> (OrderedTx, mpsc::UnboundedReceiver<Msg>, JoinHandle<()>) {
    let (tx, rx) = ordered_queue::channel();
    let (replies, results) = mpsc::unbounded_channel();
    (tx, results, tokio::spawn(run_ordered(rx, ctl.clone(), attachments, replies, CONTROL_ID)))
}

pub(in crate::workspace) async fn request(peer: &mut TestPeer, method: &str, payload: Value) -> Value {
    let call = request_method(peer, method).await;
    assert_eq!(call["payload"], payload, "{method}");
    call["id"].clone()
}

pub(in crate::workspace) async fn request_method(peer: &mut TestPeer, method: &str) -> Value {
    let call = next_request(peer).await;
    assert_eq!(call["method"], method, "{call}");
    call
}

pub(in crate::workspace) async fn next_request(peer: &mut TestPeer) -> Value {
    bounded(async {
        loop {
            match peer.next().await.unwrap().unwrap() {
                Message::Text(text) => {
                    let call: Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(call["type"], "request");
                    return call;
                }
                Message::Ping(_) | Message::Pong(_) => (),
                other => panic!("expected a control request, got {other:?}"),
            }
        }
    })
    .await
}

async fn resize(peer: &mut TestPeer, geometry: Geometry) -> Value {
    let (method, payload) = resize_payload(geometry);
    request(peer, method, payload).await
}

pub(in crate::workspace) async fn reply(peer: &mut TestPeer, id: Value, payload: Value) {
    response(peer, json!({"type":"response", "id":id, "payload":payload})).await;
}

async fn response(peer: &mut TestPeer, response: Value) {
    bounded(peer.send(Message::text(response.to_string()))).await.unwrap();
}

async fn result(replies: &mut mpsc::UnboundedReceiver<Msg>, expected: &DragUpdate) -> anyhow::Result<u64> {
    let Some(Msg::DragResizeResult { control_id, update, result, .. }) = bounded(replies.recv()).await else {
        panic!("expected a drag result for {expected:?}");
    };
    assert_eq!(control_id, CONTROL_ID);
    assert_eq!(update.generation, expected.generation);
    assert_eq!(update.session, expected.session);
    assert_eq!(update.window, expected.window);
    assert_eq!(update.target, expected.target);
    assert_eq!(update.gesture, expected.gesture);
    assert_eq!(update.sample, expected.sample);
    assert_eq!(update.geometry, expected.geometry);
    result
}

async fn finish(worker: JoinHandle<()>, ctl: Control, mut peer: TestPeer, mut results: mpsc::UnboundedReceiver<Msg>) {
    bounded(worker).await.unwrap();
    assert!(bounded(results.recv()).await.is_none(), "unexpected worker result");
    ctl.close();
    bounded(async {
        loop {
            match peer.next().await.unwrap().unwrap() {
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => (),
                other => panic!("unexpected request after the queue drained: {other:?}"),
            }
        }
    })
    .await;
}

#[tokio::test]
async fn worker_locks_claim_through_submission_without_locking_the_reply_wait() {
    let (ctl, _events, mut peer) = test_control_peer().await;
    let generation = ctl.connection();
    let (tx, mut rx) = ordered_queue::channel();
    let (replies, mut results) = mpsc::unbounded_channel();
    let lock = tx.clone();
    let (checked, submission) = oneshot::channel();
    rx.before_drag_submit = Some(Box::new(move || {
        let _ = checked.send(lock.locked_for_submission());
    }));
    let attachments = Attachments::new(ctl.clone(), generation, SESSION.into());
    let worker = tokio::spawn(run_ordered(rx, ctl.clone(), attachments, replies, CONTROL_ID));
    let first = update(generation, &Gesture::new(), 1, Geometry::Ratio(0.35));
    tx.send(Ordered::DragResize(first.clone())).unwrap();
    assert!(bounded(submission).await.unwrap(), "an unsent resize must not leave the queue's lock");
    let held = resize(&mut peer, first.geometry).await;
    assert!(!tx.locked_for_submission());

    let superseded = update(generation, &Gesture::new(), 2, Geometry::Ratio(0.45));
    let moved = update(generation, &Gesture::new(), 1, geometry(true, 0.5));
    let latest = update(generation, &Gesture::new(), 1, Geometry::Ratio(0.65));
    tx.send(Ordered::DragResize(superseded)).unwrap();
    tx.send(Ordered::DragResize(moved.clone())).unwrap();
    tx.send(ordinary("session.view", json!({"session_id":SESSION}))).unwrap();
    tx.send(Ordered::DragResize(latest.clone())).unwrap();
    tx.retain_drags(|update| update.target != moved.target);
    assert!(moved.gesture.is_cancelled());
    drop(tx);

    reply(&mut peer, held, json!({"revision":2})).await;
    let id = request(&mut peer, "session.view", json!({"session_id":SESSION})).await;
    reply(&mut peer, id, json!({})).await;
    let id = resize(&mut peer, latest.geometry).await;
    reply(&mut peer, id, json!({"revision":3})).await;
    assert_eq!(result(&mut results, &first).await.unwrap(), 2);
    assert_eq!(result(&mut results, &latest).await.unwrap(), 3);
    finish(worker, ctl, peer, results).await;
}

#[tokio::test]
async fn held_drag_bursts_send_only_the_in_flight_and_exact_release_positions() {
    for float in [false, true] {
        let (ctl, _events, mut peer) = test_control_peer().await;
        let generation = ctl.connection();
        let (tx, mut results, worker) = start(&ctl, Attachments::new(ctl.clone(), generation, SESSION.into()));
        let first_geometry = geometry(float, 0.2);
        let mut preview = Preview::new(Gesture::new(), first_geometry);
        assert!(submit(&tx, &mut preview, generation, 0));
        let first = resize(&mut peer, first_geometry).await;
        for sample in 1..=200 {
            preview.geometry = geometry(float, 0.2 + sample as f64 * 0.002);
            assert!(submit(&tx, &mut preview, generation, sample));
            assert_eq!(tx.pending(), 1);
        }
        preview.geometry = geometry(float, 0.6005);
        preview.released = true;
        // The final divider movement is smaller than the intermediate wire threshold.
        assert!(submit(&tx, &mut preview, generation, 201));
        assert_eq!(tx.pending(), 1);
        tx.send(ordinary("session.view", json!({"session_id":SESSION}))).unwrap();
        drop(tx);

        reply(&mut peer, first, json!({"revision":2})).await;
        let final_id = resize(&mut peer, preview.geometry).await;
        reply(&mut peer, final_id, json!({"revision":3})).await;
        let sentinel = request(&mut peer, "session.view", json!({"session_id":SESSION})).await;
        reply(&mut peer, sentinel, json!({})).await;
        assert_eq!(result(&mut results, &update(generation, &preview.gesture, 0, first_geometry)).await.unwrap(), 2);
        assert_eq!(
            result(&mut results, &update(generation, &preview.gesture, 201, preview.geometry)).await.unwrap(),
            3
        );
        finish(worker, ctl, peer, results).await;
    }
}

#[tokio::test]
async fn identical_release_reuses_the_receipt_or_queues_a_final_resize_before_restore_and_focus() {
    let (ctl, _events, mut peer) = test_control_peer().await;
    let generation = ctl.connection();
    let (tx, mut results, worker) = start(&ctl, Attachments::new(ctl.clone(), generation, SESSION.into()));
    let mut preview = Preview::new(Gesture::new(), geometry(true, 0.4));
    assert!(submit(&tx, &mut preview, generation, 1));
    let id = resize(&mut peer, preview.geometry).await;
    reply(&mut peer, id, json!({"revision":2})).await;
    let first_update = update(generation, &preview.gesture, 1, preview.geometry);
    let revision = result(&mut results, &first_update).await.unwrap();
    assert!(preview.acknowledge(&preview.gesture.clone(), 1, revision));
    preview.released = true;
    assert!(!submit(&tx, &mut preview, generation, 2));
    assert!(preview.ready(2));
    let rename = json!({"session_id":SESSION, "label":"renamed"});
    tx.send(ordinary("session.set_label", rename.clone())).unwrap();
    assert!(submit(&tx, &mut preview, generation, 2));
    let restore = json!({"session_id":SESSION, "layer_id":"float", "state":"normal", "focus":true});
    let focus = json!({"session_id":SESSION, "wrap":true});
    let mut order = FocusOrder::default();
    order.queue(&tx, generation, FocusCall::mutation("session.set_layer_state", restore.clone()), None, false);
    order.queue(&tx, generation, FocusCall::select(SESSION, FocusRequest::NextPane { wrap: true }), None, false);
    drop(tx);

    let id = request(&mut peer, "session.set_label", rename).await;
    reply(&mut peer, id, json!({})).await;
    let id = resize(&mut peer, preview.geometry).await;
    reply(&mut peer, id, json!({"revision":3})).await;
    let id = request(&mut peer, "session.set_layer_state", restore).await;
    reply(&mut peer, id, json!({})).await;
    let id = request(&mut peer, "session.focus_next_pane", focus).await;
    reply(&mut peer, id, json!({})).await;
    assert_eq!(result(&mut results, &update(generation, &preview.gesture, 2, preview.geometry)).await.unwrap(), 3);
    finish(worker, ctl, peer, results).await;
}

#[tokio::test]
async fn a_new_drag_position_does_not_overtake_theme_focus_keyboard_resize_or_close() {
    let (ctl, _events, mut peer) = test_control_peer().await;
    let generation = ctl.connection();
    let (tx, mut results, worker) = start(&ctl, Attachments::new(ctl.clone(), generation, SESSION.into()));
    let gesture = Gesture::new();
    let split = |sample, ratio| update(generation, &gesture, sample, Geometry::Ratio(ratio));
    let first = split(0, 0.2);
    tx.send(Ordered::DragResize(first.clone())).unwrap();
    let held = resize(&mut peer, first.geometry).await;

    let theme = |slot| json!({"session_id":SESSION, "block_id":"left", "method":"set_theme", "args":{"slot":slot}});
    let focus = json!({"session_id":SESSION, "block_id":"right"});
    let mut order = FocusOrder::default();
    let (completed, mut completion) = oneshot::channel();
    let float = update(generation, &Gesture::new(), 0, geometry(true, 0.4));
    let final_update = split(3, 0.7);
    tx.send(Ordered::DragResize(split(1, 0.3))).unwrap();
    tx.send(Ordered::SetTheme { connection: generation, payload: theme("a") }).unwrap();
    order.queue(
        &tx,
        generation,
        FocusCall::select(SESSION, FocusRequest::Block("right".into())),
        Some(FocusCompletion {
            reply: watch::channel(None).0,
            from_revision: 0,
            may_focus: Some(completed),
            tab_pick: None,
            read: None,
            _ordered_until_view: None,
            failure_notice: None,
            surface: None,
            directional: false,
            hold: None,
        }),
        false,
    );
    tx.send(Ordered::DragResize(float.clone())).unwrap();
    for ratio in [0.45, 0.5] {
        let (method, payload) = resize_payload(Geometry::Ratio(ratio));
        tx.send(ordinary(method, payload)).unwrap();
    }
    tx.send(Ordered::SetTheme { connection: generation, payload: theme("b") }).unwrap();
    tx.send(Ordered::DragResize(split(2, 0.6))).unwrap();
    tx.send(Ordered::DragResize(final_update.clone())).unwrap();
    tx.send(close(generation)).unwrap();
    drop(tx);

    assert!(order.pending(generation));
    reply(&mut peer, held, json!({"revision":2})).await;
    let id = request(&mut peer, "block.method", theme("a")).await;
    assert!(order.pending(generation));
    reply(&mut peer, id, json!({})).await;
    let id = request(&mut peer, "session.focus_block", focus).await;
    assert!(!order.pending(generation));
    assert_eq!(completion.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    reply(&mut peer, id, json!({})).await;
    assert!(bounded(completion).await.unwrap());
    let id = resize(&mut peer, float.geometry).await;
    reply(&mut peer, id, json!({"revision":3})).await;
    for ratio in [0.45, 0.5] {
        let id = resize(&mut peer, Geometry::Ratio(ratio)).await;
        reply(&mut peer, id, json!({})).await;
    }
    let id = request(&mut peer, "block.method", theme("b")).await;
    reply(&mut peer, id, json!({})).await;
    let id = resize(&mut peer, final_update.geometry).await;
    reply(&mut peer, id, json!({"revision":4})).await;
    let id = request(&mut peer, "session.attach", json!({"session_id":SESSION})).await;
    let view = json!({"session_id":SESSION, "revision":4, "windows":[{"window_id":"w"},{"window_id":"other"}]});
    reply(&mut peer, id, json!({"view":view})).await;
    let id = request(
        &mut peer,
        "session.close_window",
        json!({"session_id":SESSION, "window_id":"w", "undoable_for_secs":60}),
    )
    .await;
    reply(&mut peer, id, json!({"revision":5})).await;
    for (expected, revision) in [(&first, 2), (&float, 3), (&final_update, 4)] {
        assert_eq!(result(&mut results, expected).await.unwrap(), revision);
    }
    finish(worker, ctl, peer, results).await;
}

#[tokio::test]
async fn failed_resize_cancels_pending_and_late_samples_but_not_a_fresh_gesture() {
    for refusal in [true, false] {
        let (ctl, _events, mut peer) = test_control_peer().await;
        let generation = ctl.connection();
        let (tx, mut results, worker) = start(&ctl, Attachments::new(ctl.clone(), generation, SESSION.into()));
        let gesture = Gesture::new();
        let first = update(generation, &gesture, 0, Geometry::Ratio(0.3));
        tx.send(Ordered::DragResize(first.clone())).unwrap();
        let held = resize(&mut peer, first.geometry).await;
        let pending = update(generation, &gesture, 1, Geometry::Ratio(0.5));
        tx.send(Ordered::DragResize(pending.clone())).unwrap();
        tx.send(ordinary("session.view", json!({"session_id":SESSION}))).unwrap();
        if refusal {
            response(
                &mut peer,
                json!({"type":"response", "id":held, "error":{"code":"refused", "message":"resize refused"}}),
            )
            .await;
        } else {
            reply(&mut peer, held, json!({})).await;
        }
        let error = result(&mut results, &first).await.unwrap_err();
        if refusal {
            assert_eq!(control::rpc_error_code(&error), Some("refused"));
        } else {
            assert!(error.to_string().contains("no revision"));
        }
        assert!(gesture.is_cancelled());
        let serial = tx.serial();
        assert!(tx.send(Ordered::DragResize(pending)).is_err());
        assert_eq!(tx.serial(), serial);
        let fresh = update(generation, &Gesture::new(), 0, Geometry::Ratio(0.7));
        tx.send(Ordered::DragResize(fresh.clone())).unwrap();
        drop(tx);
        let id = request(&mut peer, "session.view", json!({"session_id":SESSION})).await;
        reply(&mut peer, id, json!({})).await;
        let id = resize(&mut peer, fresh.geometry).await;
        reply(&mut peer, id, json!({"revision":3})).await;
        assert_eq!(result(&mut results, &fresh).await.unwrap(), 3);
        finish(worker, ctl, peer, results).await;
    }
}

#[tokio::test]
async fn unanswered_resize_is_not_retried_and_its_pending_release_is_not_dispatched() {
    let (ctl, _events, mut peer) = test_control_peer().await;
    let ctl = ctl.with_short_reply_deadline();
    let generation = ctl.connection();
    let (tx, mut results, worker) = start(&ctl, Attachments::new(ctl.clone(), generation, SESSION.into()));
    let gesture = Gesture::new();
    let first = update(generation, &gesture, 1, Geometry::Ratio(0.3));
    tx.send(Ordered::DragResize(first.clone())).unwrap();
    let held = resize(&mut peer, first.geometry).await;
    let final_update = update(generation, &gesture, 2, Geometry::Ratio(0.7));
    tx.send(Ordered::DragResize(final_update.clone())).unwrap();
    tx.send(ordinary("session.view", json!({"session_id":SESSION}))).unwrap();

    let message = bounded(results.recv()).await.unwrap();
    let Msg::DragResizeResult { control_id, update, result, unanswered_notice } = message else {
        panic!("expected a timeout result");
    };
    assert_eq!(control_id, CONTROL_ID);
    assert_eq!(update.gesture, gesture);
    assert_eq!(update.sample, first.sample);
    assert!(control::is_unanswered(&result.unwrap_err()));
    assert!(gesture.is_cancelled());
    assert!(tx.send(Ordered::DragResize(final_update)).is_err());
    assert!(unanswered_notice.is_some());
    // A late answer doesn't change the cancellation decision.
    reply(&mut peer, held, json!({"revision":2})).await;
    let id = request(&mut peer, "session.view", json!({"session_id":SESSION})).await;
    reply(&mut peer, id, json!({})).await;
    drop(tx);
    finish(worker, ctl, peer, results).await;
}

#[tokio::test]
async fn disconnect_cancels_the_old_gesture_and_pending_old_scope_cannot_reach_the_resumed_socket() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, mut events, mut peer) = connect_test_peer(&listener).await;
    let generation = ctl.connection();
    let attachments = Attachments::new(ctl.clone(), generation, SESSION.into());
    // Hold the worker at the compound request so a different old gesture is still queued on reconnect.
    let transaction = attachments.begin(generation).await.unwrap();
    let (tx, mut results, worker) = start(&ctl, attachments.clone());
    let gesture = Gesture::new();
    let first = update(generation, &gesture, 0, Geometry::Ratio(0.3));
    tx.send(Ordered::DragResize(first.clone())).unwrap();
    resize(&mut peer, first.geometry).await;
    tx.send(Ordered::DragResize(update(generation, &gesture, 1, Geometry::Ratio(0.5)))).unwrap();
    let (sent, receipt) = oneshot::channel();
    tx.send(Ordered::UndoClose {
        connection: generation,
        navigation: 0,
        sent,
        settled: watch::channel(()).0,
        focus: None,
        origin: None,
        input: None,
    })
    .unwrap();
    let stale = update(generation, &Gesture::new(), 0, geometry(true, 0.4));
    tx.send(Ordered::DragResize(stale.clone())).unwrap();
    drop(peer);
    assert!(matches!(bounded(events.recv()).await, Some(Event::Lost(_))));
    assert!(result(&mut results, &first).await.is_err());
    assert!(gesture.is_cancelled());
    assert!(!stale.gesture.is_cancelled());
    let mut peer = accept_test_peer(&listener, true).await;
    let Some(Event::Back { resumed: true, connection }) = bounded(events.recv()).await else {
        panic!("expected a resumed connection");
    };
    assert_ne!(generation, connection);
    let fresh = update(connection, &Gesture::new(), 0, geometry(true, 0.7));
    tx.send(Ordered::DragResize(fresh.clone())).unwrap();
    drop(tx);
    drop(transaction);

    assert!(bounded(receipt).await.is_err());
    let id = resize(&mut peer, fresh.geometry).await;
    reply(&mut peer, id, json!({"revision":2})).await;
    assert!(result(&mut results, &stale).await.is_err());
    assert!(stale.gesture.is_cancelled());
    assert_eq!(result(&mut results, &fresh).await.unwrap(), 2);
    finish(worker, ctl, peer, results).await;
}

#[test]
fn queue_coalesces_only_matching_scope_and_moves_the_replacement_behind_close() {
    let (tx, mut rx) = ordered_queue::channel();
    let base = update(1, &Gesture::new(), 0, Geometry::Ratio(0.25));
    let other_gen = DragUpdate { generation: 2, gesture: Gesture::new(), ..base.clone() };
    let other_window = DragUpdate { window: "other".into(), gesture: Gesture::new(), ..base.clone() };
    let other_session = DragUpdate { session: "other".into(), gesture: Gesture::new(), ..base.clone() };
    let latest = DragUpdate { gesture: Gesture::new(), sample: 1, geometry: Geometry::Ratio(0.5), ..base.clone() };
    for update in [base.clone(), other_gen.clone(), other_window.clone(), other_session.clone()] {
        tx.send(Ordered::DragResize(update)).unwrap();
    }
    tx.send(close(1)).unwrap();
    tx.send(Ordered::DragResize(latest.clone())).unwrap();
    assert_eq!(tx.serial(), 6);
    for expected in [other_gen, other_window, other_session] {
        let Ordered::DragResize(queued) = rx.try_recv().unwrap() else { panic!("expected drag") };
        assert_eq!(queued.generation, expected.generation);
        assert_eq!(queued.window, expected.window);
        assert_eq!(queued.session, expected.session);
    }
    assert!(matches!(rx.try_recv().unwrap(), Ordered::Close(..)));
    tx.cancel_drag(&base.gesture);
    let Ordered::DragResize(queued) = rx.try_recv().unwrap() else { panic!("expected latest drag") };
    assert_eq!(queued.gesture, latest.gesture);
    assert!(!queued.gesture.is_cancelled());
    assert_eq!(queued.geometry, latest.geometry);
    assert!(rx.try_recv().is_err());
}

#[test]
fn chrome_release_samples_the_endpoint_and_only_the_matching_revision_hands_back_placement() {
    use gpui_kit::{AppContext, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point, px};

    super::with_test_workspace(
        module_path!(),
        "chrome_release_samples_the_endpoint_and_only_the_matching_revision_hands_back_placement",
        |workspace, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
            let connection = ctl.connection();
            let (tx, mut rx) = ordered_queue::channel();
            let (read_tx, mut reads) = mpsc::unbounded_channel();
            let view = |revision, ratio| {
                json!({"session_id": SESSION, "revision": revision, "active_window_id": "w", "windows": [{
                    "window_id": "w", "layers": [{"layer_id": "base", "kind": "tiled", "layout": {"split": {
                        "direction": "horizontal", "ratio": ratio,
                        "before": {"block_id": "left"}, "after": {"block_id": "right"},
                    }}}],
                }]})
            };
            workspace
                .update(cx, |ws, _, _| {
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                    ws.motion = crate::motion::Style::Natural;
                    crate::workspace::tests::mark_test_attached(ws);
                    ws.rt = rt.handle().clone();
                    ws.msg_tx = read_tx;
                    crate::workspace::tests::bootstrap_test_control_as(ws, CONTROL_ID, ctl.clone(), connection);
                    ws.ordered_tx = Some(tx);
                    crate::workspace::tests::bootstrap_test_display(ws, SESSION, connection);
                    ws.on_view(view(1, 0.5));
                })
                .unwrap();
            cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            let ws = workspace.read(cx).unwrap();
            let divider = &ws.surface.placement.dividers[0];
            let grab = divider.bounds.center();
            let release = point(grab.x + px(60.0), px(0.0));
            assert!(!ws.surface.stage_area.contains(&release));
            let expected = divider.ratio_at(release.x.as_f32(), ws.gap(), 0.0);
            let down = || {
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: grab,
                    click_count: 1,
                    modifiers: Modifiers::default(),
                    first_mouse: false,
                })
            };
            let up = |position| {
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    click_count: 1,
                    modifiers: Modifiers::default(),
                })
            };
            cx.update_window(workspace.into(), |_, window, cx| {
                for event in [down(), up(grab), up(release)] {
                    window.dispatch_event(event, cx);
                }
            })
            .unwrap();
            assert!(rx.try_recv().is_err(), "a tap or orphan release must not resize");
            cx.update_window(workspace.into(), |_, window, cx| {
                window.dispatch_event(down(), cx);
                window.dispatch_event(up(release), cx);
            })
            .unwrap();
            let Ordered::DragResize(update) = rx.try_recv().expect("release on chrome must submit the endpoint") else {
                panic!("expected the final resize");
            };
            assert_eq!(update.geometry, Geometry::Ratio(expected));
            assert!(rx.try_recv().is_err());
            cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            let ws = workspace.read(cx).unwrap();
            assert!(ws.surface.pane_motion["left"].settled());
            let edge = ws.painted_bounds("left").unwrap().right() + px(ws.gap() / 2.0);
            assert!((edge - release.x).abs() <= px(1.0));
            workspace
                .update(cx, |ws, _, _| {
                    assert!(ws.surface.drag.is_none());
                    assert!(ws.geometry_previews()[&update.target].released);
                    ws.on_drag_resize_result(CONTROL_ID - 1, update.clone(), Ok(1), None);
                    assert!(ws.geometry_previews()[&update.target].submission.as_ref().unwrap().revision.is_none());
                    ws.on_drag_resize_result(CONTROL_ID, update.clone(), Ok(3), None);
                    ws.on_view(view(2, 0.5));
                    assert_eq!(ws.geometry_previews()[&update.target].geometry, update.geometry);
                })
                .unwrap();
            let confirmation = rt.block_on(async {
                let id = request(&mut peer, "session.view", json!({"session_id":SESSION})).await;
                reply(&mut peer, id, view(3, expected)).await;
                bounded(reads.recv()).await.unwrap()
            });
            assert!(matches!(&confirmation, Msg::DragViewResult { control_id: CONTROL_ID, update: confirmed, .. }
                if confirmed.generation == connection && confirmed.sample == update.sample));
            workspace
                .update(cx, |ws, _, cx| {
                    ws.on_msg(confirmation, cx);
                    assert!(ws.geometry_previews().is_empty());
                    ws.on_view(view(4, 0.6));
                    assert!(ws.geometry_previews().is_empty());

                    for result in [Ok(view(4, 0.6)), Err(anyhow::anyhow!("read failed"))] {
                        let capture = ws.geometry_capture(update.target.clone(), grab, cx).unwrap();
                        let geometry = Geometry::Ratio(0.65);
                        assert!(ws.update_geometry_preview(&capture, Some(geometry), true));
                        let Ordered::DragResize(next) = rx.try_recv().unwrap() else { panic!("expected a resize") };
                        ws.on_drag_resize_result(CONTROL_ID, next.clone(), Ok(5), None);
                        assert!(ws.geometry_previews()[&next.target].submission.as_ref().unwrap().read_requested);
                        ws.on_drag_view_result(CONTROL_ID, next, result, cx);
                        assert!(ws.geometry_previews().is_empty(), "an unconfirmed read must not leave a mask");
                        assert_eq!(ws.view_floor(), 4);
                        assert!(ws.toast.as_ref().unwrap().text.contains("Couldn't confirm"));
                    }
                })
                .unwrap();
            ctl.close();
        },
    );
}

#[test]
fn pending_resizes_follow_the_captured_window_and_cancel_if_its_target_moves() {
    use gpui_kit::{Bounds, point, px, size};

    super::with_test_workspace(
        module_path!(),
        "pending_resizes_follow_the_captured_window_and_cancel_if_its_target_moves",
        |workspace, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, _peer) = rt.block_on(test_control_peer());
            let generation = ctl.connection();
            let (tx, mut rx) = ordered_queue::channel();
            let view = |revision, active, owner, x| {
                let layers = |id| {
                    if owner == id {
                        json!([{"layer_id": "float", "kind": "floating", "bounds": [x, 0.1, 0.5, 0.5],
                            "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                                "before": {"block_id":"left"}, "after": {"block_id":"right"}}}}])
                    } else {
                        json!([])
                    }
                };
                json!({"session_id": SESSION, "revision": revision, "active_window_id": active,
                    "windows": [{"window_id": "w", "layers": layers("w")},
                                {"window_id": "other", "layers": layers("other")}]})
            };
            workspace
                .update(cx, |ws, window, cx| {
                    crate::workspace::tests::bootstrap_test_display(ws, SESSION, generation);
                    crate::workspace::tests::bootstrap_test_control(ws, ctl, generation);
                    ws.ordered_tx = Some(tx.clone());
                    ws.surface.stage_area = Bounds { origin: point(px(0.), px(0.)), size: size(px(1000.), px(700.)) };
                    ws.surface.stage_window = Some("w".into());
                    ws.note_stage_frame(window);
                    ws.on_view(view(1, "w", "w", 0.1));
                    let begin_split = |ws: &mut crate::workspace::Workspace| {
                        let w = ws.snapshot().active_window().unwrap().raw();
                        let mut placed = crate::split::place_window(w, ws.surface.stage_area, ws.gap());
                        let divider = placed.dividers.pop().unwrap();
                        let capture = ws.geometry_capture(divider.target(), divider.bounds.center(), cx).unwrap();
                        ws.surface.drag = Some(crate::workspace::Drag::Divider {
                            divider,
                            gap: ws.gap(),
                            minimum: 60.0,
                            capture: capture.clone(),
                        });
                        capture
                    };
                    let capture = begin_split(ws);
                    let Some(crate::workspace::Drag::Divider { divider, .. }) = &ws.surface.drag else {
                        panic!("expected a divider capture");
                    };
                    let stale_hit = divider.clone();
                    assert!(ws.update_geometry_preview(&capture, Some(Geometry::Ratio(0.6)), false));
                    ws.on_view(view(2, "w", "w", 0.25));
                    assert!(ws.surface.drag.is_none(), "the float moved the captured split's parent");
                    assert!(ws.current_divider(&stale_hit, &stale_hit.target()).is_none());
                    assert_eq!(tx.pending(), 0);
                    assert!(ws.geometry_previews().is_empty());

                    let capture = begin_split(ws);
                    ws.surface.drag = None;
                    assert!(ws.update_geometry_preview(&capture, Some(Geometry::Ratio(0.7)), true));
                    ws.on_view(view(3, "other", "w", 0.25));
                    assert!(ws.geometry_previews().is_empty());
                    assert_eq!(tx.pending(), 1, "navigation alone doesn't reorder or discard the final resize");
                    ws.on_view(view(4, "other", "other", 0.25));
                    assert_eq!(tx.pending(), 0, "an unsent resize must not cross with its border blocks");

                    ws.surface.stage_window = Some("other".into());
                    let capture = begin_split(ws);
                    assert!(ws.update_geometry_preview(&capture, Some(Geometry::Ratio(0.6)), false));
                    let float = ws.geometry_capture(Target::Layer("float".into()), capture.grab, cx).unwrap();
                    let bounds = Geometry::BoundsFractions([0.25, 0.12, 0.5, 0.5]);
                    assert!(ws.update_geometry_preview(&float, Some(bounds), true));
                    tx.send(ordinary("session.view", json!({"session_id": SESSION}))).unwrap();
                    ws.command_in(crate::workspace::Command::CloseWindow, window, cx);
                    assert!(ws.surface.drag.is_none());
                    assert!(matches!(rx.try_recv().unwrap(), Ordered::DragResize(update) if update.geometry == bounds));
                    assert!(matches!(rx.try_recv().unwrap(), Ordered::Call(method, _) if method == "session.view"));
                    assert!(rx.try_recv().is_err());
                })
                .unwrap();
        },
    );
}

fn split_view(revision: u64, ratio: f64) -> Value {
    json!({"session_id":SESSION, "revision":revision, "active_window_id":"w", "windows":[{
        "window_id":"w", "focused_block_id":"left", "layers":[{"layer_id":"base", "kind":"tiled", "layout":{"split":{
            "direction":"horizontal", "ratio":ratio,
            "before":{"block_id":"left"}, "after":{"block_id":"right"},
        }}}],
    }, {"window_id":"other", "layers":[]}]})
}

fn with_divider(
    name: &str,
    run: impl FnOnce(WindowHandle<Workspace>, &mut App, &tokio::runtime::Runtime, TestPeer, OrderedRx) + 'static,
) {
    with_divider_using(module_path!(), name, run);
}

pub(in crate::workspace) fn with_divider_using(
    module: &str,
    name: &str,
    run: impl FnOnce(WindowHandle<Workspace>, &mut App, &tokio::runtime::Runtime, TestPeer, OrderedRx) + 'static,
) {
    super::with_test_workspace(module, name, |workspace, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, peer) = rt.block_on(test_control_peer());
        let (tx, rx) = ordered_queue::channel();
        workspace
            .update(cx, |ws, _, _| {
                ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                crate::workspace::tests::mark_test_attached(ws);
                ws.rt = rt.handle().clone();
                let connection = ctl.connection();
                crate::workspace::tests::bootstrap_test_control_as(ws, CONTROL_ID, ctl, connection);
                ws.ordered_tx = Some(tx);
                crate::workspace::tests::bootstrap_test_display(ws, SESSION, connection);
                ws.on_view(split_view(1, 0.5));
            })
            .unwrap();
        draw(workspace, cx);
        run(workspace, cx, &rt, peer, rx);
    });
}

fn draw(ws: WindowHandle<Workspace>, cx: &mut App) {
    cx.update_window(ws.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
}

pub(in crate::workspace) fn input(
    ws: WindowHandle<Workspace>,
    cx: &mut App,
    events: impl IntoIterator<Item = PlatformInput>,
) {
    cx.update_window(ws.into(), |_, w, cx| {
        for ev in events {
            w.dispatch_event(ev, cx);
        }
    })
    .unwrap();
}

pub(in crate::workspace) fn down(position: Point<Pixels>) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        position,
        button: MouseButton::Left,
        click_count: 1,
        modifiers: Default::default(),
        first_mouse: false,
    })
}

pub(in crate::workspace) fn up(position: Point<Pixels>) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent {
        position,
        button: MouseButton::Left,
        click_count: 1,
        modifiers: Default::default(),
    })
}

pub(in crate::workspace) fn motion(position: Point<Pixels>, pressed_button: Option<MouseButton>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button, modifiers: Default::default() })
}

#[test]
fn review_focus_main_divider_survives_peer_focus() {
    with_divider("review_focus_main_divider_survives_peer_focus", |ws, cx, _, _, mut rx| {
        ws.update(cx, |ws, _, cx| {
            ws.open_test_presenter("other", cx);
            let mut view = split_view(2, 0.5);
            view["active_window_id"] = json!("other");
            assert!(ws.apply_view(view));
        })
        .unwrap();
        draw(ws, cx);
        let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        input(ws, cx, [down(grab)]);
        assert!(matches!(ws.read(cx).unwrap().surface.drag, Some(Drag::Divider { .. })));
        ws.update(cx, |ws, _, _| {
            let mut view = split_view(3, 0.5);
            view["active_window_id"] = json!("other");
            assert!(ws.apply_view(view));
        })
        .unwrap();
        input(ws, cx, [up(point(grab.x + px(25.), grab.y))]);
        let Ordered::DragResize(update) = rx.try_recv().expect("main divider must submit its resize") else {
            panic!("expected a divider resize");
        };
        assert_eq!(update.window, "w");
        assert!(matches!(update.geometry, Geometry::Ratio(ratio) if ratio > 0.5));
    });
}

#[test]
fn resize_cancels_before_the_next_layout_or_release() {
    with_divider("resize_cancels_before_the_next_layout_or_release", |ws, cx, _, _, mut rx| {
        let state = ws.read(cx).unwrap();
        let grab = state.surface.placement.dividers[0].bounds.center();
        let area = state.surface.stage_area;
        let at = point(grab.x + px(25.), grab.y);
        input(ws, cx, [down(grab), motion(at, Some(MouseButton::Left))]);
        assert_eq!(ws.read(cx).unwrap().ordered_tx.as_ref().unwrap().pending(), 1);
        cx.update_window(ws.into(), |_, window, cx| {
            let mut size = window.viewport_size();
            size.width += px(100.);
            window.resize(size);
            window.bounds_changed(cx);
            assert_eq!(window.viewport_size(), size);
        })
        .unwrap();
        assert_eq!(ws.read(cx).unwrap().surface.stage_area, area, "there was no intervening layout");
        assert!(ws.read(cx).unwrap().surface.drag.is_none());
        input(ws, cx, [up(at)]);
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn stale_hitboxes_cannot_start_a_drag_until_the_resized_stage_is_laid_out() {
    with_divider("stale_hitboxes_cannot_start_a_drag_until_the_resized_stage_is_laid_out", |ws, cx, _, _, mut rx| {
        let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        cx.update_window(ws.into(), |_, window, cx| {
            let mut size = window.viewport_size();
            size.width += px(100.);
            window.resize(size);
            window.bounds_changed(cx);
        })
        .unwrap();
        input(ws, cx, [down(grab), up(point(grab.x + px(25.), grab.y))]);
        assert!(rx.try_recv().is_err(), "the stale divider must not submit a resize");
        draw(ws, cx);
        let new_grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        assert_ne!(new_grab, grab);
        input(ws, cx, [down(new_grab), up(point(new_grab.x + px(25.), new_grab.y))]);
        assert!(matches!(rx.try_recv(), Ok(Ordered::DragResize(_))));
    });
}

#[test]
fn a_bounds_callback_without_a_changed_frame_preserves_the_drag() {
    with_divider("a_bounds_callback_without_a_changed_frame_preserves_the_drag", |ws, cx, _, _, mut rx| {
        let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        input(ws, cx, [down(grab)]);
        cx.update_window(ws.into(), |_, window, cx| window.bounds_changed(cx)).unwrap();
        input(ws, cx, [up(point(grab.x + px(25.), grab.y))]);
        assert!(matches!(rx.try_recv(), Ok(Ordered::DragResize(_))));
    });
}

#[test]
fn releasing_right_during_a_left_drag_does_not_cancel_unpressed_wayland_motion() {
    with_divider(
        "releasing_right_during_a_left_drag_does_not_cancel_unpressed_wayland_motion",
        |ws, cx, _, _, mut rx| {
            let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
            let PlatformInput::MouseDown(right_down) = down(grab) else { unreachable!() };
            let PlatformInput::MouseUp(right_up) = up(grab) else { unreachable!() };
            let at = point(grab.x + px(25.), grab.y);
            let release = point(grab.x + px(40.), grab.y);
            let state = ws.read(cx).unwrap();
            let expected = state.surface.placement.dividers[0].ratio_at(release.x.as_f32(), state.gap(), 0.0);
            input(
                ws,
                cx,
                [
                    down(grab),
                    PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Right, ..right_down }),
                    PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Right, ..right_up }),
                    motion(at, None),
                ],
            );
            assert!(ws.read(cx).unwrap().surface.drag.is_some());
            assert!(matches!(rx.try_recv(), Ok(Ordered::DragResize(_))), "movement should still resize");
            input(ws, cx, [up(release)]);
            assert!(
                matches!(rx.try_recv(), Ok(Ordered::DragResize(update)) if update.geometry == Geometry::Ratio(expected))
            );
        },
    );
}

#[test]
fn a_keyboard_grow_starts_at_the_released_drag_position() {
    use crate::workspace::Command;

    with_divider("a_keyboard_grow_starts_at_the_released_drag_position", |ws, cx, _, _, mut rx| {
        let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        input(ws, cx, [down(grab), up(point(grab.x + px(100.), grab.y))]);
        ws.update(cx, |ws, window, cx| ws.command_in(Command::ResizePane("right", 2.), window, cx)).unwrap();
        let Ordered::DragResize(drag) = rx.try_recv().unwrap() else { panic!("expected the drag endpoint") };
        let Ordered::Call(method, payload) = rx.try_recv().unwrap() else { panic!("expected keyboard resize") };
        let Geometry::Ratio(released) = drag.geometry else { unreachable!() };
        assert_eq!(method, "session.resize_pane");
        let grown = payload["ratio"].as_f64().unwrap();
        assert!((grown - released - 0.02).abs() < 0.0001, "grow from {released}, got {grown}");
    });
}

#[test]
fn app_shutdown_cancels_the_capture_while_the_workspace_is_still_alive() {
    with_divider("app_shutdown_cancels_the_capture_while_the_workspace_is_still_alive", |ws, cx, _, _, mut rx| {
        let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        input(ws, cx, [down(grab), motion(point(grab.x + px(25.), grab.y), Some(MouseButton::Left))]);
        let entity = ws
            .update(cx, |ws, _, cx| {
                assert!(ws.surface.drag.is_some());
                assert_eq!(ws.ordered_tx.as_ref().unwrap().pending(), 1);
                cx.entity()
            })
            .unwrap();
        cx.shutdown();
        assert!(entity.read(cx).surface.drag.is_none());
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn an_unpressed_move_cancels_an_unfinished_drag_without_sending_the_endpoint() {
    with_divider(
        "an_unpressed_move_cancels_an_unfinished_drag_without_sending_the_endpoint",
        |ws, cx, _, _, mut rx| {
            let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
            let at = point(grab.x + px(25.), grab.y);
            input(ws, cx, [down(grab), motion(at, Some(MouseButton::Left))]);
            assert_eq!(ws.read(cx).unwrap().ordered_tx.as_ref().unwrap().pending(), 1);
            input(ws, cx, [motion(point(at.x + px(5.), at.y), None)]);
            let state = ws.read(cx).unwrap();
            assert!(state.surface.drag.is_none());
            assert!(state.geometry_previews().is_empty());
            input(ws, cx, [up(at)]);
            assert!(rx.try_recv().is_err());
        },
    );
}

#[test]
fn moved_release_can_restore_the_old_ratio_after_a_remote_view_changes_it() {
    with_divider("moved_release_can_restore_the_old_ratio_after_a_remote_view_changes_it", |ws, cx, _, _, mut rx| {
        let bounds = ws.read(cx).unwrap().surface.placement.dividers[0].bounds;
        let at = bounds.center();
        let grab = point(at.x - px(1.), at.y);
        input(ws, cx, [down(grab)]);
        ws.update(cx, |ws, _, _| ws.on_view(split_view(2, 0.6))).unwrap();
        input(ws, cx, [up(grab)]);
        assert!(rx.try_recv().is_err(), "the stationary tap must still be ignored");
        input(ws, cx, [down(grab), up(at)]);
        let Ordered::DragResize(update) = rx.try_recv().expect("moved release must submit the original ratio") else {
            panic!("expected a resize");
        };
        assert_eq!(update.geometry, Geometry::Ratio(0.5));
    });
}

#[test]
fn removing_the_window_directly_cancels_the_unfinished_capture() {
    with_divider("removing_the_window_directly_cancels_the_unfinished_capture", |ws, cx, _, _, mut rx| {
        let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        input(ws, cx, [down(grab), motion(point(grab.x + px(25.), grab.y), Some(MouseButton::Left))]);
        assert_eq!(ws.read(cx).unwrap().ordered_tx.as_ref().unwrap().pending(), 1);
        cx.update_window(ws.into(), |_, w, cx| {
            let root = w.root::<Workspace>().flatten().unwrap();
            assert!(!root.update(cx, |ws, cx| ws.defer_transfer_close(w, cx)));
            w.remove_window();
        })
        .unwrap();
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn an_unanswered_cancelled_drag_reads_the_view_without_removing_a_new_preview() {
    with_divider(
        "an_unanswered_cancelled_drag_reads_the_view_without_removing_a_new_preview",
        |ws, cx, rt, mut peer, mut rx| {
            let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
            let at = point(grab.x + px(25.), grab.y);
            input(ws, cx, [down(grab), motion(at, Some(MouseButton::Left))]);
            let Ordered::DragResize(update) = rx.try_recv().unwrap() else { panic!("expected the in-flight resize") };
            let (tx, mut reads) = mpsc::unbounded_channel();
            ws.update(cx, |ws, _, _| {
                ws.msg_tx = tx;
                ws.cancel_geometry_capture();
                assert!(ws.geometry_previews().is_empty());
            })
            .unwrap();
            input(ws, cx, [down(grab), motion(at, Some(MouseButton::Left))]);
            let Ordered::DragResize(fresh) = rx.try_recv().unwrap() else { panic!("expected a fresh resize") };
            let unanswered = || Err(control::Unanswered { waited: Duration::from_secs(1) }.into());
            ws.update(cx, |ws, _, _| {
                ws.on_drag_resize_result(CONTROL_ID - 1, update.clone(), unanswered(), None);
                ws.on_drag_resize_result(CONTROL_ID, update, unanswered(), None);
                assert_eq!(ws.geometry_previews()[&fresh.target].gesture, fresh.gesture);
            })
            .unwrap();
            rt.block_on(async {
                let id = request(&mut peer, "session.view", json!({"session_id":SESSION})).await;
                reply(&mut peer, id, split_view(2, 0.6)).await;
                assert!(matches!(bounded(reads.recv()).await, Some(Msg::View { .. })));
                assert!(
                    tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err(),
                    "only the current scope should issue a read"
                );
            });
            assert!(rx.try_recv().is_err(), "the resize must not be retried");
        },
    );
}

#[test]
fn chrome_release_clears_header_hover_without_waiting_for_motion() {
    use crate::header::HeaderBtn;
    with_divider("chrome_release_clears_header_hover_without_waiting_for_motion", |ws, cx, _, _, mut rx| {
        let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        input(ws, cx, [down(grab)]);
        ws.update(cx, |ws, _, _| ws.surface.hovered_btn = Some(("left".into(), HeaderBtn::Close))).unwrap();
        input(ws, cx, [up(point(grab.x + px(25.), px(0.)))]);
        assert!(ws.read(cx).unwrap().surface.hovered_btn.is_none());
        assert!(matches!(rx.try_recv(), Ok(Ordered::DragResize(_))));
        assert!(rx.try_recv().is_err(), "release must not act on the header button");
    });
}

fn parked_resize_confirmation(name: &'static str, read_reply: bool) {
    use crate::{
        float_shelf::Tab,
        workspace::{
            pane_layout::tests::{draw_second, park, retire, second_stage},
            presenters::Scope,
        },
    };

    with_divider(name, move |main, cx, _, _, mut rx| {
        let entity = main.update(cx, |_, _, cx| cx.entity()).unwrap();
        let second = second_stage(&entity, cx);
        let key = park(second, Scope::Tab("w".into()), cx);
        let grab = entity.read(cx).surface.placement.dividers[0].bounds.center();
        draw_second(second, cx);
        entity.update(cx, |ws, cx| {
            let connection = ws.accepted_epoch();
            let tab = Tab::new(connection, ws.endpoint(), SESSION, "w");
            let target = ws.surface.placement.dividers[0].target();
            let main_capture = ws.geometry_capture(target.clone(), grab, cx).unwrap();
            assert!(ws.update_geometry_preview(&main_capture, Some(Geometry::Ratio(0.55)), true));
            let Ordered::DragResize(main_update) = rx.try_recv().unwrap() else { panic!("expected main resize") };
            ws.with_surface(key, |ws| {
                ws.surface.float_shelf.accept_tab(Some(tab));
                let divider = &ws.surface.placement.dividers[0];
                let capture = ws.geometry_capture(target, divider.bounds.center(), cx).unwrap();
                assert!(ws.update_geometry_preview(&capture, Some(Geometry::Ratio(0.65)), true));
            })
            .unwrap();
            let Ordered::DragResize(update) = rx.try_recv().unwrap() else { panic!("expected parked resize") };
            ws.on_drag_resize_result(CONTROL_ID, update.clone(), Ok(101), None);
            ws.with_surface(key, |ws| {
                assert!(ws.geometry_previews()[&update.target].submission.as_ref().unwrap().read_requested);
            })
            .unwrap();

            let view = split_view(101, 0.65);
            if read_reply {
                ws.on_msg(Msg::DragViewResult { control_id: CONTROL_ID, update, result: Ok(view) }, cx);
            } else {
                ws.on_msg(Msg::View { control_id: CONTROL_ID, connection, session: SESSION.into(), view }, cx);
            }
            assert_eq!(ws.view_floor(), 101, "the workspace admitted the confirming view");
            assert!(ws.toast.is_none(), "a confirmed resize must not show a failure");
            ws.with_surface(key, |ws| {
                assert!(ws.geometry_previews().is_empty(), "the parked preview must settle on view admission");
            })
            .unwrap();
            assert_eq!(ws.geometry_previews()[&main_update.target].gesture, main_update.gesture);
        });
        retire(&entity, key, cx);
    });
}

#[test]
fn a_confirming_read_settles_the_originating_parked_resize() {
    parked_resize_confirmation("a_confirming_read_settles_the_originating_parked_resize", true);
}

#[test]
fn an_ordinary_view_settles_an_acknowledged_parked_resize() {
    parked_resize_confirmation("an_ordinary_view_settles_an_acknowledged_parked_resize", false);
}

#[test]
fn confirmation_view_marks_the_new_front_tab_seen() {
    with_divider("confirmation_view_marks_the_new_front_tab_seen", |ws, cx, _, _, mut rx| {
        let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        input(ws, cx, [down(grab), up(point(grab.x + px(25.), grab.y))]);
        let Ordered::DragResize(update) = rx.try_recv().unwrap() else { panic!("expected a final resize") };
        ws.update(cx, |ws, _, cx| {
            ws.surface.window_active = true;
            assert!(ws.front_tab_counts_as_seen());
            ws.mark_unread(Some("w".into()));
            ws.mark_unread(Some("other".into()));
            assert!(!ws.unread_hold.clears("w"));
            assert!(ws.tab_flags("other").unread);
            let mut view = split_view(2, 0.5);
            view["active_window_id"] = json!("other");
            ws.on_msg(Msg::DragViewResult { control_id: CONTROL_ID, update, result: Ok(view) }, cx);
            assert_eq!(ws.snapshot().active_window_id(), Some("other"));
            assert!(ws.unread_hold.clears("w"), "the old front tab no longer holds its unread mark");
            assert!(!ws.tab_flags("other").unread, "the new front tab has been seen");
        })
        .unwrap();
    });
}

#[test]
fn a_confirmation_updates_the_view_under_a_newer_drag_preview() {
    with_divider("a_confirmation_updates_the_view_under_a_newer_drag_preview", |ws, cx, _, _, mut rx| {
        let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        input(ws, cx, [down(grab), up(point(grab.x + px(25.), grab.y))]);
        let Ordered::DragResize(old) = rx.try_recv().unwrap() else { panic!("expected a final resize") };
        draw(ws, cx);
        let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        input(ws, cx, [down(grab), motion(point(grab.x + px(25.), grab.y), Some(MouseButton::Left))]);
        let Ordered::DragResize(fresh) = rx.try_recv().unwrap() else { panic!("expected a fresh sample") };
        let Geometry::Ratio(confirmed) = old.geometry else { unreachable!() };
        ws.update(cx, |ws, _, cx| {
            ws.on_msg(
                Msg::DragViewResult { control_id: CONTROL_ID, update: old, result: Ok(split_view(2, confirmed)) },
                cx,
            );
            assert_eq!(ws.geometry_previews()[&fresh.target].gesture, fresh.gesture);
        })
        .unwrap();
        input(ws, cx, [motion(grab, None)]);
        draw(ws, cx);
        let state = ws.read(cx).unwrap();
        assert!(state.geometry_previews().is_empty());
        assert_eq!(state.view_floor(), 2);
        assert_eq!(
            state.surface.placement.dividers[0].bounds.center(),
            grab,
            "cancellation reveals the confirmed edge"
        );
    });
}

#[test]
fn releasing_then_regrabbing_and_cancelling_sends_neither_queued_position() {
    with_divider("releasing_then_regrabbing_and_cancelling_sends_neither_queued_position", |ws, cx, _, _, mut rx| {
        let grab = ws.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        input(ws, cx, [down(grab), up(point(grab.x + px(25.), grab.y))]);
        draw(ws, cx);
        let state = ws.read(cx).unwrap();
        let second_grab = state.surface.placement.dividers[0].bounds.center();
        let tx = state.ordered_tx.clone().unwrap();
        assert_eq!(tx.pending(), 1);
        let next = point(second_grab.x + px(25.), second_grab.y);
        input(ws, cx, [down(second_grab), motion(next, Some(MouseButton::Left))]);
        assert_eq!(tx.serial(), 2);
        assert_eq!(tx.pending(), 1, "the new position supersedes the earlier one");
        input(ws, cx, [motion(next, None)]);
        assert!(rx.try_recv().is_err(), "cancelling does not resurrect the old endpoint");
    });
}

#[test]
fn a_final_float_position_without_replacement_stays_before_restore_and_focus() {
    let (tx, mut rx) = ordered_queue::channel();
    let mut preview = Preview::new(Gesture::new(), geometry(true, 0.4));
    preview.released = true;
    assert!(submit(&tx, &mut preview, 1, 1));
    let mut order = FocusOrder::default();
    order.queue(&tx, 1, FocusCall::mutation("session.set_layer_state", json!({"state":"normal"})), None, false);
    order.queue(&tx, 1, FocusCall::select(SESSION, FocusRequest::NextPane { wrap: false }), None, false);
    assert!(matches!(rx.try_recv().unwrap(), Ordered::DragResize(update) if update.geometry == preview.geometry));
    assert!(matches!(
        rx.try_recv().unwrap(),
        Ordered::Focus { call: FocusCall::Mutation { method: "session.set_layer_state", .. }, .. }
    ));
    assert!(matches!(
        rx.try_recv().unwrap(),
        Ordered::Focus { call: FocusCall::Select { request: FocusRequest::NextPane { .. }, .. }, .. }
    ));
    assert!(rx.try_recv().is_err());
}

#[test]
fn cancel_drags_keeps_ordinary_jobs_and_dropping_the_receiver_drops_focus_receipts() {
    let (tx, mut rx) = ordered_queue::channel();
    let split = update(1, &Gesture::new(), 0, Geometry::Ratio(0.4));
    let float = update(1, &Gesture::new(), 0, geometry(true, 0.4));
    tx.send(Ordered::DragResize(split.clone())).unwrap();
    tx.send(close(1)).unwrap();
    tx.send(Ordered::DragResize(float.clone())).unwrap();
    let mut focus = FocusOrder::default();
    let (completed, mut completion) = oneshot::channel();
    let done = FocusCompletion {
        reply: watch::channel(None).0,
        from_revision: 0,
        may_focus: Some(completed),
        tab_pick: None,
        read: None,
        _ordered_until_view: None,
        failure_notice: None,
        surface: None,
        directional: false,
        hold: None,
    };
    focus.queue(&tx, 1, FocusCall::select(SESSION, FocusRequest::Block("left".into())), Some(done), false);
    tx.cancel_drags();
    assert!(split.gesture.is_cancelled() && float.gesture.is_cancelled());
    assert_eq!(tx.serial(), 4);
    assert!(matches!(rx.try_recv(), Ok(Ordered::Close(..))));
    assert_eq!(tx.pending(), 1);
    assert!(focus.pending(1));
    drop(rx);
    assert!(!focus.pending(1));
    assert_eq!(completion.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    assert!(tx.send(ordinary("session.view", json!({}))).is_err());
    assert_eq!(tx.serial(), 4);
}
