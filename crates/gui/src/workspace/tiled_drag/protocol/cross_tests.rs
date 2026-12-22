mod input;

use std::time::Duration;

use futures::SinkExt;
use tokio_tungstenite::tungstenite::Message;

use super::{
    tests::{ID, SESSION, bounded, finish, read, ready, start, view},
    *,
};
use crate::workspace::{
    ordered_queue,
    tests::{
        TestPeer,
        drag_resize::{next_request, reply, request},
        test_control_peer, with_test_clipboard_workspace,
    },
};

fn tab_route() -> Route {
    Route::Tab { window: "destination".into() }
}

fn tile_route(zone: Zone) -> Route {
    Route::Tile { window: "destination".into(), block: "anchor".into(), action: Action::from_zone(zone, true) }
}

fn job(ctl: &Control, active: &str, route: Route) -> PaneDrop {
    PaneDrop {
        surface: SurfaceKey::Main,
        connection: ctl.connection(),
        session: SESSION.into(),
        origin: "tab".into(),
        active: active.into(),
        hover_to: None,
        source: "source".into(),
        route,
        release_at: None,
        pending: None,
        focus_order: None,
    }
}

fn tab(id: &str, root: Value, blocks: &[&str]) -> Value {
    json!({"window_id": id, "focused_block_id": blocks[0], "layers": [{
        "kind": "tiled", "layout": root,
        "blocks": blocks.iter().map(|id| json!({"block_id": id, "flavor": "fixture.placeholder"})).collect::<Vec<_>>(),
    }]})
}

fn split(active: &str, wrapped: bool) -> Value {
    let mut raw = view();
    raw["active_window_id"] = json!(active);
    raw["windows"][0]["focused_block_id"] = json!("target");
    let dest = if wrapped {
        tab(
            "destination",
            json!({"split": {
                "split_id": "split:destination", "direction": "vertical", "ratio": 0.4,
                "before": {"block_id": "anchor"}, "after": {"block_id": "sibling"},
            }}),
            &["anchor", "sibling"],
        )
    } else {
        tab("destination", json!({"block_id": "anchor"}), &["anchor"])
    };
    raw["windows"].as_array_mut().unwrap().extend([dest, tab("unrelated", json!({"block_id": "extra"}), &["extra"])]);
    rex_core::block_view::stamp_rows(&mut raw, rex_core::control::API_REVISION);
    raw
}

fn owned(mut view: Value) -> Value {
    for tab in view["windows"].as_array_mut().unwrap() {
        for layer in tab["layers"].as_array_mut().unwrap() {
            for block in layer["blocks"].as_array_mut().unwrap() {
                block["owner"] = json!("fixture-client");
            }
        }
    }
    view
}

fn landed(mut raw: Value, active: &str, destination: &str, focus: &str) -> Value {
    raw["active_window_id"] = json!(active);
    raw["revision"] = json!(8);
    let windows = raw["windows"].as_array_mut().unwrap();
    let src = windows[0]["layers"][0]["blocks"].as_array_mut().unwrap().remove(0);
    if windows[0]["layers"][0]["blocks"] == json!([]) && windows[0]["layers"][1]["blocks"] == json!([]) {
        windows.remove(0);
    }
    if let Some(dest) = windows.iter_mut().find(|w| w["window_id"] == destination) {
        dest["layers"][0]["blocks"].as_array_mut().unwrap().push(src);
        dest["focused_block_id"] = json!(focus);
    } else {
        windows.push(tab(destination, json!({"block_id": "source"}), &["source"]));
    }
    rex_core::block_view::stamp_rows(&mut raw, rex_core::control::API_REVISION);
    raw
}

async fn create_request(peer: &mut TestPeer, method: &str, payload: Value) -> Value {
    let mut msg = next_request(peer).await;
    if msg["method"] == "block_creator.list" {
        reply(peer, msg["id"].clone(), json!({"creators": [{"flavors": [{"flavor": session::SHELL_FLAVOR}]}]})).await;
        msg = next_request(peer).await;
    }
    assert_eq!(msg["method"], method);
    let key = msg["payload"].as_object_mut().unwrap().remove("idempotency_key");
    assert!(key.as_ref().and_then(Value::as_str).is_some_and(|key| !key.is_empty()));
    assert_eq!(msg["payload"], payload);
    msg["id"].clone()
}

async fn answered(peer: &mut TestPeer, method: &str, payload: Value, response: Value) {
    let id = if matches!(method, NEW_WINDOW | NEW_SPLIT) {
        create_request(peer, method, payload).await
    } else {
        request(peer, method, payload).await
    };
    reply(peer, id, response).await;
}

async fn rejected(peer: &mut TestPeer, id: Value) {
    let error = json!({"type": "response", "id": id, "error": {"code": "refused", "message": "fixture refused"}});
    bounded(peer.send(Message::text(error.to_string()))).await.unwrap();
}

async fn submit(
    ctl: &Control,
    peer: &mut TestPeer,
    results: &mut mpsc::UnboundedReceiver<Msg>,
    raw: &Value,
    control_id: u64,
) {
    read(peer, raw.clone()).await;
    let (job, ready) = ready(results, control_id).await;
    let plan = CrossPlan::new(&job, SessionView::of(raw)).expect("valid cross-tab plan");
    assert!(ready.send(job.submit(ctl, Some(plan))).is_ok());
}

async fn outcome(results: &mut mpsc::UnboundedReceiver<Msg>, control_id: u64) -> (Option<Value>, Option<String>) {
    let Some(Msg::PaneDrop(Update::CrossFinished { control_id: expected, view, error, .. })) =
        bounded(results.recv()).await
    else {
        panic!("expected the cross-tab drop to finish");
    };
    assert_eq!(expected, control_id);
    let view = match view {
        CrossView::Final(view) => Some(view),
        CrossView::Skipped => None,
        _ => panic!("unexpected drop recovery"),
    };
    (view, error)
}

fn moved_to(anchor: &str, direction: &str, side: &str) -> Value {
    json!({"session_id": SESSION, "block_id": "source", "anchor_block_id": anchor, "direction": direction, "side": side, "ratio": 0.5})
}

fn holder_close() -> Value {
    json!({"session_id": SESSION, "block_id": "holder"})
}

#[tokio::test]
async fn tab_and_tile_drops_use_the_right_split_and_keep_existing_focus() {
    let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
    let (tx, mut results, worker) = start(&ctl, ID);
    let cases = [
        ("tab", tab_route(), "horizontal", "after"),
        ("destination", tile_route(Zone::Left), "horizontal", "before"),
        ("destination", tile_route(Zone::Right), "horizontal", "after"),
        ("destination", tile_route(Zone::Top), "vertical", "before"),
        ("destination", tile_route(Zone::Bottom), "vertical", "after"),
        ("destination", tile_route(Zone::Middle), "horizontal", "before"),
    ];
    for (active, route, _, _) in &cases {
        tx.send(Ordered::PaneDrop(job(&ctl, active, route.clone()))).unwrap();
    }
    drop(tx);
    for (active, _, direction, side) in cases {
        let raw = split(active, false);
        submit(&ctl, &mut peer, &mut results, &raw, ID).await;
        answered(&mut peer, MOVE, moved_to("anchor", direction, side), json!({})).await;
        let final_view = landed(raw, active, "destination", "anchor");
        read(&mut peer, final_view.clone()).await;
        assert_eq!(outcome(&mut results, ID).await, (Some(final_view), None));
    }
    finish(worker, ctl, peer, results).await;
}

#[tokio::test]
async fn wraps_the_root_and_creates_a_new_window_without_leaving_holders_or_repeating_focus() {
    let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
    let (tx, mut results, worker) = start(&ctl, ID);
    for route in [tab_route(), Route::NewTab] {
        tx.send(Ordered::PaneDrop(job(&ctl, "tab", route))).unwrap();
    }
    tx.send(Ordered::Call("session.list".into(), json!({}))).unwrap();
    drop(tx);
    for new in [false, true] {
        let raw = split("tab", true);
        submit(&ctl, &mut peer, &mut results, &raw, ID).await;
        if new {
            answered(
                &mut peer,
                NEW_WINDOW,
                json!({"session_id": SESSION, "layout": session::shell_layout(None), "focus": false}),
                json!({"window_id": "new-tab", "block_ids": ["holder"]}),
            )
            .await;
        } else {
            answered(
                &mut peer,
                NEW_SPLIT,
                json!({
                    "session_id": SESSION, "anchor_id": "split:destination", "direction": "horizontal", "side": "after",
                    "ratio": 0.5, "layout": session::shell_layout(None), "focus": false,
                }),
                json!({"block_ids": ["holder"]}),
            )
            .await;
        }
        answered(&mut peer, MOVE, moved_to("holder", "horizontal", "after"), json!({})).await;
        answered(&mut peer, CLOSE, holder_close(), json!({})).await;
        let mut final_view = if new {
            let unfocused = landed(raw, "tab", "new-tab", "source");
            read(&mut peer, unfocused.clone()).await;
            answered(&mut peer, FOCUS, json!({"session_id": SESSION, "block_id": "source"}), json!({})).await;
            unfocused
        } else {
            landed(raw, "tab", "destination", "anchor")
        };
        if new {
            final_view["active_window_id"] = json!("new-tab");
            final_view["revision"] = json!(9);
        }
        read(&mut peer, final_view.clone()).await;
        assert_eq!(outcome(&mut results, ID).await, (Some(final_view), None));
    }
    answered(&mut peer, "session.list", json!({}), json!({})).await;
    finish(worker, ctl, peer, results).await;
}

#[tokio::test]
async fn fixes_focus_once_only_when_needed_and_a_float_keeps_the_source_tab_alive() {
    let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
    let (tx, mut results, worker) = start(&ctl, ID);
    for _ in 0..2 {
        tx.send(Ordered::PaneDrop(job(&ctl, "tab", tab_route()))).unwrap();
    }
    drop(tx);
    for floating in [false, true] {
        let mut raw = split("tab", false);
        raw["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().pop();
        raw["windows"][0]["layers"][0]["layout"] = json!({"block_id": "source"});
        raw["windows"][0]["focused_block_id"] = json!(if floating { "float" } else { "source" });
        if !floating {
            raw["windows"][0]["layers"][1]["blocks"] = json!([]);
        }
        submit(&ctl, &mut peer, &mut results, &raw, ID).await;
        answered(&mut peer, MOVE, moved_to("anchor", "horizontal", "after"), json!({})).await;
        let (active, focused) = if floating { ("destination", "source") } else { ("unrelated", "anchor") };
        let after_move = landed(raw, active, "destination", focused);
        read(&mut peer, after_move.clone()).await;
        let block = if floating { "float" } else { "source" };
        answered(&mut peer, FOCUS, json!({"session_id": SESSION, "block_id": block}), json!({})).await;
        let mut final_view = after_move;
        final_view["revision"] = json!(9);
        final_view["active_window_id"] = json!(if floating { "tab" } else { "destination" });
        read(&mut peer, final_view.clone()).await;
        assert_eq!(outcome(&mut results, ID).await, (Some(final_view), None));
    }
    finish(worker, ctl, peer, results).await;
}

#[tokio::test]
async fn an_unanswered_focus_correction_needs_a_fresh_view() {
    lost_focus_requires_recovery(false).await;
}

#[tokio::test]
async fn a_lost_final_focus_read_does_not_report_a_failed_drop() {
    lost_focus_requires_recovery(true).await;
}

async fn lost_focus_requires_recovery(answer_focus: bool) {
    let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
    let ctl = ctl.with_short_reply_deadline();
    let (tx, mut results, worker) = start(&ctl, ID);
    tx.send(Ordered::PaneDrop(job(&ctl, "tab", tab_route()))).unwrap();
    drop(tx);
    let raw = split("tab", false);
    submit(&ctl, &mut peer, &mut results, &raw, ID).await;
    answered(&mut peer, MOVE, moved_to("anchor", "horizontal", "after"), json!({})).await;
    read(&mut peer, landed(raw, "destination", "destination", "source")).await;
    let focus = request(&mut peer, FOCUS, json!({"session_id": SESSION, "block_id": "target"})).await;
    if answer_focus {
        reply(&mut peer, focus, json!({})).await;
        request(&mut peer, VIEW, json!({"session_id": SESSION})).await;
    }
    let result = bounded(results.recv()).await;
    assert!(matches!(&result, Some(Msg::PaneDrop(Update::CrossFinished { view: CrossView::NeedsRecovery, .. }))));
    let Some(Msg::PaneDrop(Update::CrossFinished { job, error, .. })) = result else { unreachable!() };
    assert_eq!(error.as_deref(), Some("The pane moved, but Rex did not confirm the final focus."));
    if !answer_focus {
        let mut corrected = landed(split("tab", false), "tab", "destination", "source");
        corrected["revision"] = json!(9);
        let (view, _) = tokio::join!(cross_tab::recover_view(&job, &ctl), read(&mut peer, corrected.clone()));
        assert_eq!(view, Some(corrected), "the correction landed without a reply or an announcement");
    }
    finish(worker, ctl, peer, results).await;
}

#[tokio::test]
async fn stale_or_mismatched_scope_never_authorizes_the_first_mutation() {
    let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
    let (tx, mut results, worker) = start(&ctl, ID);
    let raw = split("tab", false);
    let mut wrong_session = raw.clone();
    wrong_session["session_id"] = json!("other");
    let mut moved_source = raw.clone();
    moved_source["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().remove(0);
    let mut missing_destination = raw.clone();
    missing_destination["windows"].as_array_mut().unwrap().remove(1);
    for stale in [wrong_session, moved_source, missing_destination, split("destination", false)] {
        tx.send(Ordered::PaneDrop(job(&ctl, "tab", tab_route()))).unwrap();
        read(&mut peer, stale).await;
        assert_eq!(outcome(&mut results, ID).await, (None, None));
    }
    tx.send(Ordered::PaneDrop(job(&ctl, "tab", tab_route()))).unwrap();
    drop(tx);
    read(&mut peer, raw).await;
    let (_, auth) = ready(&mut results, ID).await;
    drop(auth);
    assert_eq!(outcome(&mut results, ID).await, (None, None));
    finish(worker, ctl, peer, results).await;
}

#[tokio::test]
async fn failed_creation_or_missing_holder_never_moves_or_closes_a_guessed_id() {
    let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
    let (tx, mut results, worker) = start(&ctl, ID);
    for returned in [None, Some(json!({"block_ids": []})), Some(json!({"block_ids": ["source"]}))] {
        tx.send(Ordered::PaneDrop(job(&ctl, "tab", Route::NewTab))).unwrap();
        let raw = split("tab", false);
        submit(&ctl, &mut peer, &mut results, &raw, ID).await;
        let id = create_request(
            &mut peer,
            NEW_WINDOW,
            json!({"session_id": SESSION, "layout": session::shell_layout(None), "focus": false}),
        )
        .await;
        let unconfirmed = returned.is_some();
        if let Some(returned) = returned {
            reply(&mut peer, id, returned).await;
        } else {
            rejected(&mut peer, id).await;
        }
        read(&mut peer, raw.clone()).await;
        let (view, error) = outcome(&mut results, ID).await;
        assert_eq!(view, Some(raw));
        if unconfirmed {
            assert!(error.is_none());
            assert!(matches!(bounded(results.recv()).await, Some(Msg::CreateUnconfirmed { control_id: ID, text })
                if text == "Rex did not confirm the new tab. It may have been created, so check the sidebar before trying again."));
        } else {
            assert!(error.unwrap().contains("fixture refused"));
        }
    }
    drop(tx);
    finish(worker, ctl, peer, results).await;
}

#[tokio::test]
async fn an_unanswered_move_closes_only_the_holder_without_retrying_or_focusing() {
    let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
    let ctl = ctl.with_short_reply_deadline();
    let (tx, mut results, worker) = start(&ctl, ID);
    tx.send(Ordered::PaneDrop(job(&ctl, "tab", Route::NewTab))).unwrap();
    tx.send(Ordered::Call("session.list".into(), json!({}))).unwrap();
    drop(tx);
    let raw = split("tab", false);
    submit(&ctl, &mut peer, &mut results, &raw, ID).await;
    answered(
        &mut peer,
        NEW_WINDOW,
        json!({"session_id": SESSION, "layout": session::shell_layout(None), "focus": false}),
        json!({"window_id": "new-tab", "block_ids": ["holder"]}),
    )
    .await;
    let late = request(&mut peer, MOVE, moved_to("holder", "horizontal", "after")).await;
    let close = request(&mut peer, CLOSE, holder_close()).await;
    reply(&mut peer, late, json!({})).await;
    reply(&mut peer, close, json!({})).await;
    read(&mut peer, raw.clone()).await;
    let (view, error) = outcome(&mut results, ID).await;
    assert_eq!(view, Some(raw));
    assert!(error.unwrap().contains("wasn't confirmed and wasn't sent again"));
    answered(&mut peer, "session.list", json!({}), json!({})).await;
    finish(worker, ctl, peer, results).await;
}

#[tokio::test]
async fn shell_creator_and_each_method_are_required_only_on_routes_that_use_them() {
    let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
    let methods = [VIEW, MOVE, FOCUS, NEW_WINDOW, NEW_SPLIT, CLOSE];
    for shell in [false, true] {
        let mut cache = MethodCache::pending(ID, ctl.connection());
        tokio::join!(cache.fetch(&ctl), async {
            let advertised = methods.map(|name| json!({"name": name}));
            answered(&mut peer, "help.all", json!({}), json!({"methods": advertised})).await;
        });
        cache.set_shell(shell);
        let one = split("tab", false);
        let wrapped = split("tab", true);
        let one = Placement::on_tab(SessionView::of(&one), "destination").unwrap();
        let wrapped = Placement::on_tab(SessionView::of(&wrapped), "destination").unwrap();
        assert!(cache.supports(&one));
        assert_eq!(cache.supports(&wrapped), shell);
        assert_eq!(cache.supports(&Placement::NewTab), shell);
        for method in methods {
            cache.methods.remove(method);
            assert_eq!(cache.supports(&one), ![VIEW, MOVE, FOCUS].contains(&method));
            assert_eq!(cache.supports(&wrapped), shell && ![VIEW, MOVE, FOCUS, NEW_SPLIT, CLOSE].contains(&method));
            assert_eq!(
                cache.supports(&Placement::NewTab),
                shell && ![VIEW, MOVE, FOCUS, NEW_WINDOW, CLOSE].contains(&method)
            );
            cache.methods.insert(method.into());
        }
    }
    ctl.close();
}

#[tokio::test]
async fn a_missing_shell_creator_blocks_a_wrap_or_new_tab_with_a_plain_message() {
    let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
    for route in [tab_route(), Route::NewTab] {
        let raw = split("tab", true);
        let job = job(&ctl, "tab", route);
        let placement = match &job.route {
            Route::Tab { .. } => Placement::on_tab(SessionView::of(&raw), "destination").unwrap(),
            Route::NewTab => Placement::NewTab,
            _ => unreachable!(),
        };
        let task = tokio::spawn(placement.first(&job, &ctl));
        let id = request(&mut peer, "block_creator.list", json!({})).await;
        reply(&mut peer, id, json!({"creators": [{"flavors": [{"flavor": "fixture.placeholder"}]}]})).await;
        let answer = task.await.unwrap();
        let error = answer.err().expect("a missing terminal creator must refuse the drop");
        assert_eq!(error.to_string(), "This Rex server doesn't offer terminal panes.");
    }
    ctl.close();
}

#[test]
fn drop_recovery_retries_without_an_announcement_and_accepts_an_unchanged_revision() {
    with_test_clipboard_workspace(
        module_path!(),
        "drop_recovery_retries_without_an_announcement_and_accepts_an_unchanged_revision",
        |ws, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            for (case, recovers) in [true, false].into_iter().enumerate() {
                let control_id = ID + case as u64;
                let (ctl, _events, mut peer) = rt.block_on(bounded(test_control_peer()));
                let raw = owned(split("tab", false));
                let (msgs, mut updates) = mpsc::unbounded_channel();
                let (ordered_tx, mut ordered_rx) = ordered_queue::channel();
                let mut drop_job = job(&ctl, "tab", tab_route());
                app.update(|cx| {
                    ws.update(cx, |ws, _, _| {
                        let connection = ctl.connection();
                        ws.rt = rt.handle().clone();
                        crate::workspace::tests::bootstrap_test_display(ws, SESSION, connection);
                        crate::workspace::tests::mark_test_attached(ws);
                        crate::workspace::tests::bootstrap_test_control_as(ws, control_id, ctl.clone(), connection);
                        ws.msg_tx = msgs;
                        ws.ordered_tx = Some(ordered_tx);
                        ws.settings.autobalance_splits = true;
                        crate::workspace::tests::show_test_snapshot(ws, raw.clone());
                        ws.autobalance = Default::default();
                        ws.autobalance_view();
                        let id = ws.pane_drop_pending.begin(control_id, &drop_job);
                        drop_job.pending = Some(id);
                        ws.pane_drop_pending.authorize(id);
                    })
                    .unwrap();
                });
                let mut recovery = landed(raw.clone(), "tab", "destination", "anchor");
                let recovered_revision = if recovers { 9 } else { 5 };
                recovery["revision"] = json!(recovered_revision);
                recovery["windows"][0]["layers"][0]["layout"] = json!({"block_id": "target"});
                recovery["windows"][1]["layers"][0]["layout"] = json!({"split": {
                    "direction": "horizontal", "ratio": 0.6,
                    "before": {"block_id": "anchor"}, "after": {"block_id": "source"},
                }});
                let (results, worker, failed) = rt.block_on(async {
                    let (tx, mut results, worker) = start(&ctl, control_id);
                    tx.send(Ordered::PaneDrop(drop_job)).unwrap();
                    drop(tx);
                    submit(&ctl, &mut peer, &mut results, &raw, control_id).await;
                    answered(&mut peer, MOVE, moved_to("anchor", "horizontal", "after"), json!({})).await;
                    if !recovers {
                        read(&mut peer, landed(raw.clone(), "destination", "destination", "source")).await;
                        answered(&mut peer, FOCUS, json!({"session_id": SESSION, "block_id": "target"}), json!({}))
                            .await;
                    }
                    let id = request(&mut peer, VIEW, json!({"session_id": SESSION})).await;
                    rejected(&mut peer, id).await;
                    let failed = bounded(results.recv()).await.unwrap();
                    assert!(matches!(
                        failed,
                        Msg::PaneDrop(Update::CrossFinished { view: CrossView::NeedsRecovery, error: Some(_), .. })
                    ));
                    (results, worker, failed)
                });
                let check_suppression = |ws: &Workspace| {
                    assert!(ws.pane_drop_blocks_balance("tab"));
                    assert!(ws.pane_drop_blocks_balance("destination"));
                    assert!(!ws.pane_drop_blocks_balance("unrelated"));
                };
                app.update(|cx| {
                    ws.update(cx, |ws, _, cx| {
                        ws.on_msg(failed, cx);
                        check_suppression(ws);
                        let mut intermediate = if recovers { raw.clone() } else { recovery.clone() };
                        intermediate["revision"] = json!(5);
                        if !recovers {
                            intermediate["active_window_id"] = json!("destination");
                        }
                        ws.on_view(intermediate);
                        check_suppression(ws);
                    })
                    .unwrap();
                });
                let recovered = rt.block_on(async {
                    let id = request(&mut peer, VIEW, json!({"session_id": SESSION})).await;
                    if recovers {
                        reply(&mut peer, id, recovery).await;
                    } else {
                        rejected(&mut peer, id).await;
                        let before = std::time::Instant::now();
                        read(&mut peer, recovery).await;
                        assert!(before.elapsed() >= Duration::from_millis(950), "retry must back off");
                    }
                    bounded(updates.recv()).await.unwrap()
                });
                app.update(|cx| {
                    ws.update(cx, |ws, _, cx| {
                        assert!(ws.shown_pane_drop_pending());
                        ws.on_msg(recovered, cx);
                        check_suppression(ws);
                        ws.on_msg(updates.try_recv().expect("the recovered focus must be installed"), cx);
                        assert_eq!(ws.view_floor(), recovered_revision);
                        assert_eq!(ws.snapshot().active_window_id(), Some("tab"));
                        assert!(!ws.shown_pane_drop_pending());
                        assert!(!ws.pane_drop_blocks_balance("tab"));
                        assert!(!ws.pane_drop_blocks_balance("destination"));
                        while let Ok(ordered) = ordered_rx.try_recv() {
                            assert!(!matches!(ordered, Ordered::Call(method, _) if method == "session.resize_pane"));
                        }
                    })
                    .unwrap();
                });
                assert!(updates.try_recv().is_err());
                rt.block_on(finish(worker, ctl, peer, results));
            }
        },
    );
}

#[test]
fn balance_suppression_is_scoped_and_covers_the_final_layout() {
    with_test_clipboard_workspace(
        module_path!(),
        "balance_suppression_is_scoped_and_covers_the_final_layout",
        |ws, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, _peer) = rt.block_on(bounded(test_control_peer()));
            app.update(|cx| {
                ws.update(cx, |ws, _, _| {
                    let connection = ctl.connection();
                    ws.rt = rt.handle().clone();
                    crate::workspace::tests::bootstrap_test_display(ws, SESSION, connection);
                    crate::workspace::tests::mark_test_attached(ws);
                    crate::workspace::tests::bootstrap_test_control_as(ws, ID, ctl.clone(), connection);
                    crate::workspace::tests::show_test_snapshot(ws, owned(split("tab", false)));
                    ws.pane_drop_methods = Some(MethodCache::test_methods(ID, connection));
                    let (ordered, mut calls) = ordered_queue::channel();
                    ws.ordered_tx = Some(ordered);
                    ws.settings.autobalance_splits = true;
                    ws.autobalance_view();
                    let mut job = job(&ctl, "tab", tab_route());
                    job.pending = Some(ws.pane_drop_pending.begin(ID, &job));
                    assert!(!ws.pane_drop_blocks_balance("destination"));
                    let mut split_with_added = ws.snapshot().raw().clone();
                    let source = &mut split_with_added["windows"][0]["layers"][0];
                    source["blocks"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"block_id": "added", "owner": "fixture-client"}));
                    source["layout"]["split"]["after"] = json!({"split": {
                        "direction": "horizontal", "ratio": 0.5,
                        "before": {"block_id": "target"}, "after": {"block_id": "added"},
                    }});
                    split_with_added["revision"] = json!(5);
                    ws.on_view(split_with_added);
                    let Ok(Ordered::Call(method, payload)) = calls.try_recv() else {
                        panic!("an earlier split must still auto-balance before drop authorization");
                    };
                    assert_eq!(method, "session.resize_pane");
                    assert_eq!(payload["before_block_id"], "source");
                    assert_eq!(payload["after_block_id"], "target");
                    assert_eq!(payload["ratio"].as_f64(), Some(1.0 / 3.0));
                    let (ready, mut submitted) = oneshot::channel();
                    ws.on_pane_drop_update(Update::Ready {
                        control_id: ID,
                        job: job.clone(),
                        preflight: ws.snapshot().raw().clone(),
                        ready,
                    });
                    assert!(submitted.try_recv().is_ok());
                    assert!(ws.pane_drop_blocks_balance("tab"));
                    assert!(ws.pane_drop_blocks_balance("destination"));
                    assert!(!ws.pane_drop_blocks_balance("unrelated"));
                    let final_view = landed(ws.snapshot().raw().clone(), "tab", "destination", "anchor");
                    ws.finish_cross_tab_drop(ID, &job, CrossView::Final(final_view.clone()), None);
                    assert!(ws.pane_drop_blocks_balance("tab"));
                    assert!(ws.pane_drop_blocks_balance("destination"));
                    ws.on_view(final_view);
                    assert!(!ws.pane_drop_blocks_balance("tab"));
                    assert!(!ws.pane_drop_blocks_balance("destination"));
                    let mut new = job;
                    new.route = Route::NewTab;
                    let id = ws.pane_drop_pending.begin(ID, &new);
                    new.pending = Some(id);
                    ws.finish_cross_tab_drop(ID - 1, &new, CrossView::Skipped, None);
                    assert!(ws.new_tab_drop_pending());
                    assert!(!ws.pane_drop_blocks_balance("destination"));
                    ws.pane_drop_pending.authorize(id);
                    ws.note_pane_drop_holder(ID, id, "holder".into(), Some("new-tab".into()));
                    assert!(ws.new_tab_drop_pending());
                    assert!(!ws.pane_drop_blocks_balance("destination"));
                    let mut holder = split("tab", false);
                    holder["revision"] = json!(9);
                    holder["windows"].as_array_mut().unwrap().push(tab(
                        "new-tab",
                        json!({"block_id": "holder"}),
                        &["holder"],
                    ));
                    ws.on_view(owned(holder));
                    assert!(ws.new_tab_drop_pending(), "the placeholder stays until the shell is replaced");
                    assert!(ws.is_pane_drop_holder_tab(ws.snapshot().window("new-tab").unwrap()));
                    assert!(ws.pane_drop_blocks_balance("new-tab"));
                    let mut replaced = landed(split("tab", false), "new-tab", "new-tab", "source");
                    replaced["revision"] = json!(10);
                    ws.on_view(owned(replaced));
                    assert!(!ws.new_tab_drop_pending());
                    assert!(!ws.is_pane_drop_holder_tab(ws.snapshot().window("new-tab").unwrap()));
                    let installed = ws.installed_control().unwrap().clone();
                    crate::workspace::tests::bootstrap_test_control(ws, installed, ws.accepted_epoch());
                    ws.observe_pane_drop_view();
                    assert!(!ws.pane_drop_blocks_balance("tab"));
                    assert!(!ws.pane_drop_blocks_balance("new-tab"));
                })
                .unwrap()
            });
            ctl.close();
        },
    );
}
