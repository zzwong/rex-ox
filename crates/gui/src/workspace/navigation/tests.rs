mod regressions;

use super::*;
use crate::workspace::tests::{TestPeer, test_control_peer, with_test_workspace};
use futures::{SinkExt, StreamExt};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

fn place(session: &str, tab: &str, pane: &str) -> Location {
    Location::new(session, tab, pane)
}

fn view(session: &str, tab: &str, pane: &str, revision: u64) -> Value {
    json!({"session_id":session, "active_window_id":tab, "revision":revision,
        "windows":[{"window_id":tab, "focused_block_id":pane, "layers":[{"kind":"tiled",
            "blocks":[{"block_id":pane, "owner":"client", "flavor":"fixture.nonterminal"}]}]}]})
}

enum DirectAttachment {
    Confirmed,
    AwaitingRecovery,
}

fn install_navigation_peer(ws: &mut Workspace, ctl: &control::Control, snapshot: Value, direct: DirectAttachment) {
    crate::workspace::tests::bootstrap_test_control(ws, ctl.clone(), ctl.connection());
    let direct_epoch = match direct {
        DirectAttachment::Confirmed => ctl.connection(),
        DirectAttachment::AwaitingRecovery => 0,
    };
    crate::workspace::tests::bootstrap_test_display(ws, "s", direct_epoch);
    crate::workspace::tests::show_test_snapshot(ws, snapshot);
}

fn reverse_reply(cursor: u64, place: &Location) -> Value {
    json!({"reversed":true, "cursor":cursor, "session_id":place.session, "window_id":place.tab, "block_id":place.pane})
}

fn job(connection: u64, here: Location, step: Step) -> (Navigate, oneshot::Sender<()>) {
    let (keep, live) = oneshot::channel();
    let (_sent, _) = oneshot::channel();
    let stamp = Stamp { ticket: 0, sequence: 0, incarnation: 0, connection };
    (Navigate { stamp, here, step, pick_origin: false, hover_return: None, direct_focus: None, live, _sent }, keep)
}

async fn request(peer: &mut TestPeer, method: &str, payload: Value) -> Value {
    let raw = tokio::time::timeout(Duration::from_secs(2), peer.next())
        .await
        .expect("no request at mock peer")
        .unwrap()
        .unwrap();
    let request: Value = serde_json::from_str(&raw.into_text().unwrap()).unwrap();
    assert_eq!(request["method"], method);
    assert_eq!(request["payload"], payload);
    request
}

async fn answer(peer: &mut TestPeer, request: Value, payload: Value) {
    peer.send(Message::text(json!({"type":"response", "id":request["id"], "seq":0, "payload":payload}).to_string()))
        .await
        .unwrap();
}

async fn reply(peer: &mut TestPeer, method: &str, args: Value, payload: Value) {
    let asked = request(peer, method, args).await;
    answer(peer, asked, payload).await;
}

async fn update(rx: &mut mpsc::UnboundedReceiver<Msg>) -> Update {
    let Some(Msg::NavigateFinished(_, update)) = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap()
    else {
        panic!("no navigation update");
    };
    update
}

async fn landed(
    rx: &mut mpsc::UnboundedReceiver<Msg>,
    target: &Location,
    older: Option<u64>,
) -> oneshot::Sender<SwitchHandoff> {
    let Update::View { target: went, cursor, shown, .. } = update(rx).await else { panic!("did not land") };
    assert_eq!(&went, target);
    assert_eq!(cursor, older);
    shown
}

async fn quiet(peer: &mut TestPeer) {
    let unexpected = tokio::time::timeout(Duration::from_millis(70), peer.next()).await;
    assert!(unexpected.is_err(), "unexpected control frame: {unexpected:?}");
}

#[tokio::test]
async fn reverse_uses_the_method_for_the_transactions_revision() {
    use crate::workspace::tests::accept_test_peer_with_revision;

    for (revision, method) in
        [(67, "focus_history.reverse"), (68, "server.focus_history.reverse"), (74, "server.focus_history.reverse")]
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (connection, mut peer) = tokio::join!(
            control::Control::connect(&endpoint),
            accept_test_peer_with_revision(&listener, false, revision)
        );
        let (ctl, _) = connection.unwrap();
        let gate = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
        let tx = gate.begin(ctl.connection()).await.unwrap();
        let (result, ()) = tokio::join!(
            reverse(&tx, Some(7)),
            reply(&mut peer, method, json!({"cursor":7}), json!({"reversed":false}))
        );
        assert!(result.unwrap().is_none());
        ctl.close();
    }
}

#[tokio::test]
async fn frontier_back_sends_an_empty_payload_then_only_the_cursor_without_focusing() {
    let (ctl, _, mut peer) = test_control_peer().await;
    let gate = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (c, b, x) = (place("s", "t2", "c"), place("s", "t1", "b"), place("other", "t3", "x"));
    let mut walk = FocusWalk::default();
    let (first, _keep_first) = job(ctl.connection(), c.clone(), walk.plan(Direction::Back, &c).unwrap());
    tokio::join!(first.run(&gate, &tx), async {
        reply(&mut peer, "server.focus_history.reverse", json!({}), reverse_reply(12, &b)).await;
        reply(&mut peer, "session.view", json!({"session_id":"s"}), view("s", "t1", "b", 2)).await;
        let shown = landed(&mut rx, &b, Some(12)).await;
        quiet(&mut peer).await;
        assert!(!shown.is_closed(), "the worker waits for the handoff");
        shown.send(SwitchHandoff::Shown(None)).ok().unwrap();
        walk.reversed(12, Some(b.clone())).unwrap();
    });
    let (next, _keep_next) = job(ctl.connection(), b.clone(), walk.plan(Direction::Back, &b).unwrap());
    tokio::join!(next.run(&gate, &tx), async {
        reply(&mut peer, "server.focus_history.reverse", json!({"cursor":12}), reverse_reply(11, &x)).await;
        reply(&mut peer, "session.attach", json!({"session_id":"other"}), json!({"view":view("other","t3","x",1)}))
            .await;
        landed(&mut rx, &x, Some(11)).await.send(SwitchHandoff::ReadAgain).ok().unwrap();
        let mut refreshed = view("other", "t3", "x", 2);
        refreshed["windows"][0]["layers"][0]["blocks"][0]["flavor"] = json!("com.superlogical.terminal.shell");
        reply(&mut peer, "session.view", json!({"session_id":"other"}), refreshed).await;
        landed(&mut rx, &x, Some(11)).await.send(SwitchHandoff::Shown(None)).ok().unwrap();
        reply(&mut peer, "session.detach", json!({"session_id":"s"}), json!({})).await;
        quiet(&mut peer).await;
    });
    ctl.close();
}

#[tokio::test]
async fn replay_selects_the_exact_pane_even_in_a_different_tab_and_skips_a_deleted_pane() {
    let (ctl, _, mut peer) = test_control_peer().await;
    let gate = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (a, b) = (place("s", "t1", "a"), place("s", "t2", "b"));
    let (next, _keep) = job(ctl.connection(), a.clone(), Step::Replay(b.clone()));
    tokio::join!(next.run(&gate, &tx), async {
        let mut before = view("s", "t1", "a", 1);
        before["windows"].as_array_mut().unwrap().push(view("s", "t2", "b", 1)["windows"][0].clone());
        reply(&mut peer, "session.view", json!({"session_id":"s"}), before).await;
        reply(&mut peer, "session.focus_block", json!({"session_id":"s", "block_id":"b"}), json!({})).await;
        reply(&mut peer, "session.view", json!({"session_id":"s"}), view("s", "t2", "b", 2)).await;
        landed(&mut rx, &b, None).await.send(SwitchHandoff::Shown(None)).ok().unwrap();
        quiet(&mut peer).await;
    });
    let (gone, _keep) = job(ctl.connection(), a, Step::Replay(b));
    tokio::join!(gone.run(&gate, &tx), async {
        reply(&mut peer, "session.view", json!({"session_id":"s"}), view("s", "t1", "a", 3)).await;
        assert!(matches!(update(&mut rx).await, Update::Skipped(None)));
        quiet(&mut peer).await;
    });
    ctl.close();
}

#[tokio::test]
async fn canceled_reverse_never_attaches_its_late_destination_and_stale_jobs_do_not_send() {
    let (ctl, _, mut peer) = test_control_peer().await;
    let gate = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let c = place("s", "t2", "c");
    let (held, keep) = job(ctl.connection(), c.clone(), Step::Reverse(None));
    tokio::join!(held.run(&gate, &tx), async {
        let req = request(&mut peer, "server.focus_history.reverse", json!({})).await;
        drop(keep);
        answer(&mut peer, req, reverse_reply(12, &place("other", "t1", "x"))).await;
        quiet(&mut peer).await;
    });
    assert!(rx.try_recv().is_err());
    let (stale, _keep) = job(ctl.connection() + 1, c, Step::Reverse(None));
    stale.run(&gate, &tx).await;
    assert!(matches!(update(&mut rx).await, Update::Failed { cursor: None, .. }));
    quiet(&mut peer).await;
    ctl.close();
}

#[tokio::test]
async fn disconnect_during_reverse_reports_an_unknown_outcome_without_a_handoff() {
    let (ctl, _, mut peer) = test_control_peer().await;
    let gate = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (back, _keep) = job(ctl.connection(), place("s", "t", "c"), Step::Reverse(None));
    tokio::join!(back.run(&gate, &tx), async {
        request(&mut peer, "server.focus_history.reverse", json!({})).await;
        drop(peer);
        let Update::Failed { error, .. } = update(&mut rx).await else { panic!("lost reply must stop the step") };
        assert!(control::is_outcome_unknown(&error), "{error:#}");
    });
    assert!(rx.try_recv().is_err());
    ctl.close();
}

#[::core::prelude::v1::test]
fn rapid_directions_wait_for_the_handoff_and_a_deliberate_visit_invalidates_it() {
    with_test_workspace(
        module_path!(),
        "rapid_directions_wait_for_the_handoff_and_a_deliberate_visit_invalidates_it",
        |handle, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _, _peer) = rt.block_on(test_control_peer());
            let (tx, mut worker) = crate::workspace::ordered_queue::channel();
            handle
                .update(cx, |ws, _, cx| {
                    install_navigation_peer(ws, &ctl, view("s", "t2", "c", 1), DirectAttachment::Confirmed);
                    ws.ordered_tx = Some(tx);
                    assert!(ws.can_navigate(false));
                    assert!(!ws.can_navigate(true));
                    ws.navigate(Direction::Back);
                    ws.navigate(Direction::Back);
                    ws.navigate(Direction::Forward);
                    let Ordered::Navigate(first) = worker.try_recv().unwrap() else { panic!("expected first Back") };
                    assert_eq!(first.step, Step::Reverse(None));
                    assert!(worker.try_recv().is_err());
                    let finish = |ws: &mut Workspace,
                                  job: Navigate,
                                  place: Location,
                                  cursor,
                                  revision,
                                  cx: &mut Context<Workspace>| {
                        let (shown, mut receipt) = oneshot::channel();
                        let arriving = view(&place.session, &place.tab, &place.pane, revision);
                        ws.navigation_finished(
                            job.stamp,
                            Update::View { target: place, cursor, view: arriving, shown },
                            cx,
                        );
                        receipt.try_recv()
                    };
                    assert!(matches!(
                        finish(ws, first, place("s", "t1", "b"), Some(12), 2, cx),
                        Ok(SwitchHandoff::Shown(None))
                    ));
                    let Ordered::Navigate(second) = worker.try_recv().unwrap() else { panic!("expected second Back") };
                    assert_eq!(second.step, Step::Reverse(Some(12)));
                    assert!(worker.try_recv().is_err());
                    assert!(matches!(
                        finish(ws, second, place("s", "t1", "a"), Some(11), 3, cx),
                        Ok(SwitchHandoff::Shown(None))
                    ));
                    let Ordered::Navigate(forward) = worker.try_recv().unwrap() else {
                        panic!("expected queued Forward")
                    };
                    assert_eq!(forward.step, Step::Replay(place("s", "t1", "b")));
                    assert!(ws.can_navigate(true));
                    let mut background = view("s", "t1", "d", 4);
                    background["windows"][0]["layers"][0]["blocks"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"block_id":"b"}));
                    let (shown, mut receipt) = oneshot::channel();
                    ws.navigation_finished(
                        forward.stamp,
                        Update::View { target: place("s", "t1", "b"), cursor: None, view: background, shown },
                        cx,
                    );
                    assert!(receipt.try_recv().is_err());
                    assert!(ws.can_navigate(true), "a shared view race must preserve Forward");
                    assert_eq!(ws.location(), Some(place("s", "t1", "a")), "reject the raced landing");
                    ws.navigate(Direction::Forward);
                    let Ordered::Navigate(forward) = worker.try_recv().unwrap() else {
                        panic!("expected another Forward")
                    };
                    assert_eq!(forward.step, Step::Replay(place("s", "t1", "b")));
                    ws.choose_switch_target();
                    assert!(!ws.can_navigate(true));
                    assert!(finish(ws, forward, place("other", "t3", "x"), None, 4, cx).is_err());
                    assert_eq!(ws.location(), Some(place("s", "t1", "a")));
                    assert!(worker.try_recv().is_err());

                    ws.navigate(Direction::Back);
                    let Ordered::Navigate(fresh) = worker.try_recv().unwrap() else { panic!("expected fresh Back") };
                    assert_eq!(fresh.step, Step::Reverse(None));
                    assert!(matches!(
                        finish(ws, fresh, place("s", "t1", "b"), Some(8), 5, cx),
                        Ok(SwitchHandoff::Shown(None))
                    ));
                    ws.navigate(Direction::Back);
                    let Ordered::Navigate(empty) = worker.try_recv().unwrap() else { panic!("expected frontier Back") };
                    ws.navigation_finished(empty.stamp, Update::Empty, cx);
                    assert!(ws.can_navigate(true));

                    ws.navigate(Direction::Back);
                    ws.navigate(Direction::Back);
                    let Ordered::Navigate(held) = worker.try_recv().unwrap() else { panic!("expected held Back") };
                    let error = control::Unanswered { waited: Duration::ZERO }.into();
                    ws.navigation_finished(held.stamp, Update::Failed { cursor: None, error }, cx);
                    assert!(!ws.can_navigate(true));
                    assert!(worker.try_recv().is_err(), "a timeout must discard queued directions");

                    ws.command(crate::workspace::Command::NewFloat, cx);
                    let Ordered::NewShell { method: "session.new_layer", settled, .. } = worker.try_recv().unwrap()
                    else {
                        panic!("expected the new pane on the ordered queue");
                    };
                    ws.navigate(Direction::Back);
                    let Ordered::Navigate(back) = worker.try_recv().unwrap() else { panic!("expected Back") };
                    assert!(back.pick_origin);
                    let _ = settled.send(());
                    let (ready, mut origin) = oneshot::channel();
                    ws.navigation_finished(back.stamp, Update::Origin { view: view("s", "t1", "d", 6), ready }, cx);
                    assert_eq!(origin.try_recv().unwrap(), place("s", "t1", "d"));
                    assert!(matches!(
                        finish(ws, back, place("s", "t1", "b"), Some(7), 7, cx),
                        Ok(SwitchHandoff::Shown(None))
                    ));
                    ws.navigate(Direction::Forward);
                    let Ordered::Navigate(forward) = worker.try_recv().unwrap() else { panic!("expected Forward") };
                    assert_eq!(forward.step, Step::Replay(place("s", "t1", "d")));

                    // A resize can advance the revision before the new focus arrives.
                    ws.selecting_focus();
                    drop(forward);
                    ws.on_view(view("s", "t1", "b", 8));
                    ws.navigate(Direction::Back);
                    let Ordered::Navigate(back) = worker.try_recv().unwrap() else { panic!("expected fresh Back") };
                    assert!(back.pick_origin, "a newer revision alone does not confirm the local focus");
                })
                .unwrap();
            ctl.close();
        },
    );
}
