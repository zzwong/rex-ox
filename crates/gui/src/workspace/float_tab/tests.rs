use std::time::Duration;

use futures::SinkExt;
use gpui_kit::{App, WindowHandle, point, px};
use rex_core::control::Control;
use tokio::{net::TcpListener, runtime::Runtime, task::JoinHandle, time};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::workspace::{
    Attachments, Drag, UndoOutcome, ordered_queue,
    tests::{
        TestPeer, accept_test_peer, bootstrap_test_control, bootstrap_test_display, connect_test_peer,
        drag_resize::{reply, request},
        mark_test_attached, show_test_session, show_test_snapshot, with_test_workspace,
    },
    tiled_drag::{
        Target, Zone,
        protocol::{CrossView, MethodCache, Update as DropUpdate},
    },
};

const SESSION: &str = "fixture";

fn leaf(id: &str) -> Value {
    json!({"block_id":id})
}

fn block(id: &str) -> Value {
    json!({"block_id":id,"flavor":session::SHELL_FLAVOR,"ui":["terminal"]})
}

fn split(before: Value, after: Value, ratio: f64) -> Value {
    json!({"split":{"direction":"horizontal","before":before,"after":after,"ratio":ratio}})
}

fn vertical(before: Value, after: Value, ratio: f64) -> Value {
    json!({"split":{"direction":"vertical","before":before,"after":after,"ratio":ratio}})
}

fn tiled(panes: &[&str], layout: Value) -> Value {
    json!({"layer_id":"tiles","kind":"tiled","blocks":panes.iter().map(|id| block(id)).collect::<Vec<_>>(),"layout":layout})
}

fn floating(id: &str, state: &str) -> Value {
    json!({"layer_id":"float","kind":"floating","state":state,"blocks":[block(id)],"layout":leaf(id),
        "bounds":[0.15,0.12,0.7,0.72]})
}

fn start_view(active: &str) -> Value {
    json!({"session_id":SESSION,"revision":10,"active_window_id":active,"windows":[
        {"window_id":"source","focused_block_id":"pane","layers":[tiled(&["pane"], leaf("pane"))]},
        {"window_id":"dest","focused_block_id":"anchor","layers":[
            tiled(&["keeper","anchor"], split(leaf("keeper"),leaf("anchor"),0.6))]},
        {"window_id":"spare","focused_block_id":"elsewhere","layers":[tiled(&["elsewhere"], leaf("elsewhere"))]}
    ]})
}

fn tab<'v>(raw: &'v mut Value, id: &str) -> &'v mut Value {
    raw["windows"].as_array_mut().unwrap().iter_mut().find(|w| w["window_id"] == id).unwrap()
}

fn placed_view(revision: u64, floated: bool) -> Value {
    let mut raw = start_view("dest");
    raw["revision"] = revision.into();
    raw["windows"].as_array_mut().unwrap().remove(0);
    let dest = tab(&mut raw, "dest");
    dest["focused_block_id"] = "pane".into();
    if floated {
        dest["layers"].as_array_mut().unwrap().push(floating("pane", "normal"));
    } else {
        dest["layers"][0] =
            tiled(&["keeper", "anchor", "pane"], split(leaf("keeper"), split(leaf("anchor"), leaf("pane"), 0.5), 0.6));
    }
    rex_core::block_view::stamp_rows(&mut raw, rex_core::block_view::UI_REVISION);
    raw
}

#[test]
fn destination_prefers_the_shown_tab_then_local_history_then_neighbours() {
    let history = |session, tab| Location::new(session, tab, "history-pane");
    for (active, source, recent, only, want) in [
        ("dest", "source", vec![history(SESSION, "spare")], false, Some("dest")),
        ("dest", "dest", vec![history(SESSION, "spare"), history(SESSION, "source")], false, Some("spare")),
        (
            "dest",
            "dest",
            vec![
                history("other-session", "source"),
                history(SESSION, "closed"),
                history(SESSION, "dest"),
                history(SESSION, "spare"),
            ],
            false,
            Some("spare"),
        ),
        ("dest", "dest", vec![], false, Some("source")),
        ("source", "source", vec![], false, Some("dest")),
        ("spare", "spare", vec![], false, Some("dest")),
        ("source", "source", vec![history(SESSION, "dest")], true, None),
    ] {
        let mut raw = start_view(active);
        if only {
            raw["windows"].as_array_mut().unwrap().truncate(1);
        }
        raw["active_window_id"] = json!("spare");
        assert_eq!(destination(SessionView::of(&raw), active, source, recent.iter()), want);
    }
}

#[test]
fn eligibility_counts_all_source_layers_and_chooses_a_tiled_anchor() {
    type Alter = fn(&mut Value);
    let cases: [(Alter, &str); 6] = [
        (|v| tab(v, "source")["layers"].as_array_mut().unwrap().push(floating("extra", "minimized")), "Dock or close"),
        (|v| tab(v, "source")["layers"].as_array_mut().unwrap().push(floating("extra", "normal")), "Dock or close"),
        (|v| tab(v, "source")["layers"] = json!([floating("pane", "normal")]), "Dock or close"),
        (|v| tab(v, "dest")["zoomed_block_id"] = "anchor".into(), "Unzoom"),
        (|v| tab(v, "dest")["layers"][0] = floating("anchor", "normal"), "no tiled pane"),
        (|v| tab(v, "source")["layers"][0]["blocks"][0]["flavor"] = "fixture.placeholder".into(), "tiled terminal"),
    ];
    for (alter, want) in cases {
        let mut raw = start_view("dest");
        alter(&mut raw);
        assert!(Targets::eligible(SessionView::of(&raw), "source", "dest").unwrap_err().contains(want));
    }
    let mut raw = start_view("dest");
    assert_eq!(Targets::eligible(SessionView::of(&raw), "source", "dest").unwrap().anchor, "anchor");
    let dest = tab(&mut raw, "dest");
    dest["layers"].as_array_mut().unwrap().push(floating("extra", "normal"));
    dest["focused_block_id"] = "extra".into();
    assert_eq!(Targets::eligible(SessionView::of(&raw), "source", "dest").unwrap().anchor, "keeper");
}

fn test_plan(raw: &Value) -> Plan {
    let view = SessionView::of(raw);
    let targets = Targets::eligible(view, "source", "dest").expect("a tiled split can be floated");
    let ticket = Ticket {
        endpoint: String::new(),
        incarnation: 1,
        accepted: 1,
        direct: 1,
        session: SESSION.into(),
        navigation: 0,
        floor: 10,
        targets,
    };
    Plan::new(ticket, view).unwrap()
}

fn move_payload(pane: &str, anchor: &str, direction: &str, ratio: f64) -> Value {
    json!({"session_id":SESSION,"block_id":pane,"anchor_block_id":anchor,"direction":direction,"side":"after","ratio":ratio})
}

#[test]
fn a_two_pane_tab_plans_one_float_and_two_moves() {
    let mut raw = start_view("dest");
    tab(&mut raw, "source")["layers"][0] = tiled(&["pane", "extra"], vertical(leaf("pane"), leaf("extra"), 0.3));
    let plan = test_plan(&raw);
    let writes: Vec<_> = plan.steps.iter().filter(|step| matches!(step.action, Action::Write(_))).collect();
    assert_eq!(writes.iter().map(|step| step.method).collect::<Vec<_>>(), [MOVE, FLOAT, MOVE]);
    assert_eq!(writes[2].payload, move_payload("extra", "pane", "vertical", 0.3));
}

#[test]
fn split_plan_expands_each_parent_before_its_children() {
    let left = split(leaf("pane"), leaf("extra"), 0.6);
    let right = split(vertical(leaf("third"), leaf("fourth"), 0.42), leaf("fifth"), 0.72);
    for (deep, tree) in [(false, vertical(left.clone(), leaf("third"), 0.3)), (true, vertical(left, right, 0.31))] {
        let mut raw = start_view("dest");
        let panes = if deep { &["pane", "extra", "third", "fourth", "fifth"][..] } else { &["pane", "extra", "third"] };
        tab(&mut raw, "source")["layers"][0] = tiled(panes, tree);
        let plan = test_plan(&raw);
        let requests: Vec<_> = plan
            .steps
            .iter()
            .filter(|step| !matches!(step.action, Action::Read))
            .map(|step| (step.method, step.payload.clone()))
            .collect();
        let mut expected = vec![
            (MOVE, move_payload("pane", "anchor", "horizontal", 0.5)),
            (FLOAT, json!({"session_id":SESSION,"block_id":"pane","bounds":FLOAT_BOUNDS})),
            (MOVE, move_payload("third", "pane", "vertical", if deep { 0.31 } else { 0.3 })),
            (MOVE, move_payload("extra", "pane", "horizontal", 0.6)),
        ];
        if deep {
            expected.extend([
                (MOVE, move_payload("fifth", "third", "horizontal", 0.72)),
                (MOVE, move_payload("fourth", "third", "vertical", 0.42)),
            ]);
        }
        assert_eq!(requests, expected);
    }
}

struct Fixture {
    runtime: Runtime,
    listener: TcpListener,
    ctl: Control,
    events: mpsc::UnboundedReceiver<control::Event>,
    updates: mpsc::UnboundedSender<Msg>,
    peer: Option<TestPeer>,
    ws: WindowHandle<Workspace>,
    messages: mpsc::UnboundedReceiver<Msg>,
    worker: JoinHandle<()>,
}

async fn bounded<T>(future: impl Future<Output = T>) -> T {
    time::timeout(Duration::from_secs(5), future).await.expect("fixture did not settle")
}

impl Fixture {
    fn new(ws: WindowHandle<Workspace>, app: &mut App, active: &str) -> Self {
        Self::with_control(ws, app, active, |ctl| ctl)
    }

    fn with_control(
        ws: WindowHandle<Workspace>,
        app: &mut App,
        active: &str,
        prepare: impl FnOnce(Control) -> Control,
    ) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (listener, ctl, events, peer) = runtime.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (ctl, events, peer) = connect_test_peer(&listener).await;
            (listener, ctl, events, peer)
        });
        // A view announcement can immediately follow a reply on this socket.
        peer.get_ref().set_nodelay(true).unwrap();
        let ctl = prepare(ctl);
        let connection = ctl.connection();
        let (queue, jobs) = ordered_queue::channel();
        let (tx, messages) = mpsc::unbounded_channel();
        let incarnation = ws
            .update(app, |ws, _, _| {
                ws.rt = runtime.handle().clone();
                bootstrap_test_control(ws, ctl.clone(), connection);
                bootstrap_test_display(ws, SESSION, connection);
                assert!(!ws.was_destroyed());
                // Each peer serves a separate synthetic session, reusing the same fixture ID.
                ws.displayed.forget_announcements(SESSION);
                mark_test_attached(ws);
                ws.switches = Default::default();
                ws.tab_transfers = Default::default();
                ws.tab_reorder = Default::default();
                ws.terminals.lift_test_tombstones();
                ws.history = Default::default();
                ws.history.note(Some(Location::new(SESSION, "dest", "anchor")));
                ws.history.note(Some(Location::new(SESSION, active, if active == "dest" { "anchor" } else { "pane" })));
                show_test_snapshot(ws, start_view(active));
                ws.pane_drop_methods = Some(MethodCache::test_methods(ws.incarnation(), connection));
                ws.ordered_tx = Some(queue);
                ws.settings.autobalance_splits = true;
                ws.autobalance = Default::default();
                for pane in ["pane", "anchor", "keeper", "elsewhere", "extra", "third", "previously-closed"] {
                    ws.terminals.install_test_follower(pane);
                }
                ws.autobalance_view();
                ws.incarnation()
            })
            .unwrap();
        let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
        let worker = runtime.spawn(ordered_queue::run_ordered(jobs, ctl.clone(), attachments, tx.clone(), incarnation));
        Self { runtime, listener, ctl, events, updates: tx, peer: Some(peer), ws, messages, worker }
    }

    fn start(&self, app: &mut App) {
        self.ws
            .update(app, |ws, _, cx| {
                assert_eq!(ws.can_float_tab(Some("source")), Ok(()));
                ws.float_tab(Some("source"), cx);
                assert_eq!(ws.can_float_tab(Some("source")), Err("Another tab is already being floated."));
            })
            .unwrap();
    }

    fn next(&mut self) -> Msg {
        self.runtime.block_on(bounded(self.messages.recv())).expect("worker stopped without a result")
    }

    fn apply(&self, app: &mut App, msg: Msg) {
        self.ws.update(app, |ws, _, cx| ws.on_msg(msg, cx)).unwrap();
    }

    fn event(&mut self, app: &mut App, seq: u64, event: Value) {
        let envelope = json!({"type":"event", "seq":seq, "payload":{
            "type":"session_event", "payload":{"session_id":SESSION, "event":event}
        }});
        self.runtime.block_on(async {
            self.peer.as_mut().unwrap().send(Message::text(envelope.to_string())).await.unwrap();
            let event = bounded(self.events.recv()).await.unwrap();
            assert!(matches!(event, control::Event::Server { seq: n, .. } if n == seq));
            self.ws
                .update(app, |ws, window, cx| {
                    ws.msg_tx = self.updates.clone();
                    ws.on_event(event, window, cx);
                })
                .unwrap();
        });
    }

    fn view_announcement(&mut self, app: &mut App, revision: u64) -> Value {
        self.event(app, revision, json!({"type":"session_view_changed", "payload":{"revision":revision}}));
        self.request("session.view", json!({"session_id":SESSION}))
    }

    fn peer_view(&mut self, app: &mut App, view: Value) {
        let id = self.view_announcement(app, view["revision"].as_u64().unwrap());
        self.reply(id, view);
        let msg = self.next();
        assert!(matches!(msg, Msg::Refreshed { .. }));
        self.apply(app, msg);
    }

    fn submit(&mut self, app: &mut App, step: usize) {
        let msg = self.next();
        assert!(matches!(msg, Msg::FloatTab(Update { phase: Phase::Submit { step: n, .. }, .. }) if n == step));
        self.apply(app, msg);
    }

    fn request(&mut self, method: &str, payload: Value) -> Value {
        self.runtime.block_on(request(self.peer.as_mut().unwrap(), method, payload))
    }

    fn reply(&mut self, id: Value, payload: Value) {
        self.runtime.block_on(reply(self.peer.as_mut().unwrap(), id, payload));
    }

    fn refuse(&mut self, id: Value) {
        let error = json!({"type":"response","id":id,"error":{"code":"refused","message":"fixture refusal"}});
        self.runtime.block_on(self.peer.as_mut().unwrap().send(Message::text(error.to_string()))).unwrap();
    }

    fn rpc(&mut self, step: usize, shown: bool) -> Value {
        let index = step + usize::from(!shown);
        let (method, payload) = match index {
            0 => ("session.focus_window", json!({"session_id":SESSION,"window_id":"dest"})),
            2 => (
                "session.move_block",
                json!({"session_id":SESSION,"block_id":"pane","anchor_block_id":"anchor",
                "direction":"horizontal","side":"after","ratio":0.5}),
            ),
            4 => ("session.float_block", json!({"session_id":SESSION,"block_id":"pane","bounds":[0.15,0.12,0.7,0.72]})),
            _ => ("session.view", json!({"session_id":SESSION})),
        };
        self.request(method, payload)
    }

    fn finish(&mut self, app: &mut App) -> Result<(), Stop> {
        let msg = self.next();
        let Msg::FloatTab(Update { plan, phase: Phase::Finished(result) }) = msg else {
            panic!("the stopped job attempted another step");
        };
        self.apply(app, Msg::FloatTab(Update { plan, phase: Phase::Finished(result) }));
        result
    }

    fn advance(&self, delay: Duration) {
        self.runtime.block_on(async {
            time::pause();
            time::advance(delay).await;
            time::resume();
        });
    }

    fn reconnect_after_loss(&mut self) {
        // Lost was already delivered. Skip only the initial reconnect backoff.
        self.advance(Duration::from_millis(250));
        self.peer = Some(self.runtime.block_on(async {
            let peer = bounded(accept_test_peer(&self.listener, true)).await;
            bounded(self.ctl.wait_up()).await;
            peer
        }));
    }

    fn close(mut self, app: &mut App) {
        self.ws.update(app, |ws, _, _| ws.ordered_tx = None).unwrap();
        self.runtime.block_on(bounded(self.worker)).unwrap();
        // The worker can no longer submit requests. Anything it sent must
        // precede the marker in the control connection's FIFO.
        if let Some(peer) = &mut self.peer {
            self.runtime.block_on(expect_barrier(&self.ctl, peer));
        }
        assert!(self.messages.try_recv().is_err(), "extra worker message");
        self.ctl.close();
    }
}

async fn expect_barrier(ctl: &Control, peer: &mut TestPeer) {
    ctl.send("fixture.barrier", json!({}));
    request(peer, "fixture.barrier", json!({})).await;
}

fn successful_reply(index: usize, shown: bool) -> Value {
    let base = if shown { 11 } else { 10 };
    match index + usize::from(!shown) {
        0 => json!({"revision":base}),
        1 => {
            let mut view = start_view("dest");
            view["revision"] = base.into();
            json!({"view":view})
        }
        2 => json!({"revision":base + 1}),
        3 => placed_view(base + 1, false),
        4 => json!({"revision":base + 2}),
        5 => placed_view(base + 2, true),
        _ => unreachable!(),
    }
}

fn successful_step(f: &mut Fixture, app: &mut App, step: usize, shown: bool) {
    f.submit(app, step);
    let id = f.rpc(step, shown);
    f.reply(id, successful_reply(step, shown));
    if (step + usize::from(!shown)) % 2 == 1 {
        let msg = f.next();
        assert!(matches!(msg, Msg::FloatTab(Update { phase: Phase::Read { step: n, .. }, .. }) if n == step));
        f.apply(app, msg);
    }
}

// Rex's views after selection and each placement, independently of Plan.
fn split_view_after(writes: usize) -> Value {
    let mut raw = start_view(if writes == 0 { "source" } else { "dest" });
    raw["revision"] = (10 + writes).into();
    if writes == 5 {
        raw["windows"].as_array_mut().unwrap().remove(0);
    } else {
        let source = tab(&mut raw, "source");
        source["focused_block_id"] = if writes < 4 { "third" } else { "extra" }.into();
        if writes < 4 {
            source["tiled_zoomed_block_id"] = "third".into();
        }
        source["layers"][0] = match writes {
            0 | 1 => tiled(
                &["pane", "extra", "third"],
                vertical(split(leaf("pane"), leaf("extra"), 0.6), leaf("third"), 0.3),
            ),
            2 | 3 => tiled(&["extra", "third"], vertical(leaf("extra"), leaf("third"), 0.3)),
            4 => tiled(&["extra"], leaf("extra")),
            _ => unreachable!(),
        };
    }
    let dest = tab(&mut raw, "dest");
    if writes == 2 {
        dest["layers"][0] =
            tiled(&["keeper", "anchor", "pane"], split(leaf("keeper"), split(leaf("anchor"), leaf("pane"), 0.5), 0.6));
    }
    if writes >= 3 {
        let mut card = floating("pane", "normal");
        if writes >= 4 {
            let before = if writes == 5 { split(leaf("pane"), leaf("extra"), 0.6) } else { leaf("pane") };
            card["layout"] = vertical(before, leaf("third"), 0.3);
            card["blocks"] = if writes == 5 {
                json!([block("pane"), block("third"), block("extra")])
            } else {
                json!([block("pane"), block("third")])
            };
            dest["focused_block_id"] = if writes == 5 { "extra" } else { "third" }.into();
        }
        dest["layers"].as_array_mut().unwrap().push(card);
    }
    rex_core::block_view::stamp_rows(&mut raw, rex_core::block_view::UI_REVISION);
    raw
}

fn split_request(f: &mut Fixture, app: &mut App, step: usize) -> Value {
    f.submit(app, step);
    match step {
        2 => f.request(MOVE, move_payload("pane", "anchor", "horizontal", 0.5)),
        6 => f.request(MOVE, move_payload("third", "pane", "vertical", 0.3)),
        8 => f.request(MOVE, move_payload("extra", "pane", "horizontal", 0.6)),
        _ => f.rpc(step, true),
    }
}

fn split_step(f: &mut Fixture, app: &mut App, step: usize) {
    let id = split_request(f, app, step);
    let writes = 1 + step / 2;
    if step.is_multiple_of(2) {
        f.reply(id, json!({"revision":10+writes}));
    } else {
        f.reply(id, split_view_after(writes));
        let msg = f.next();
        assert!(matches!(msg, Msg::FloatTab(Update { phase: Phase::Read { step: n, .. }, .. }) if n == step));
        f.apply(app, msg);
    }
}

fn start_split(f: &Fixture, app: &mut App) {
    f.ws.update(app, |ws, _, _| show_test_snapshot(ws, split_view_after(0))).unwrap();
    f.start(app);
}

#[test]
fn restart_waits_between_split_float_writes() {
    use crate::updates::restart::{Blocked, Restart, blocked};
    crate::workspace::tests::with_test_workspace_at(
        module_path!(),
        "restart_waits_between_split_float_writes",
        "/lab/server.sock",
        |ws, app| {
            Restart::default().install(true, app);
            let mut f = Fixture::new(ws, app, "source");
            assert_eq!(blocked(app), None);
            start_split(&f, app);
            for step in 0..4 {
                split_step(&mut f, app, step);
            }
            // Rex confirmed the first move. The other panes still need UI submissions.
            let id = split_request(&mut f, app, 4);
            assert!(ws.read(app).unwrap().float_tab_in_progress());
            assert_eq!(blocked(app), Some(Blocked::Transfers));
            f.reply(id, json!({"revision":13}));
            for step in 5..10 {
                split_step(&mut f, app, step);
            }
            f.finish(app).unwrap();
            assert_eq!(blocked(app), None);
            f.close(app);
        },
    );
}

#[test]
fn split_float_finishes_with_rexs_focus_and_no_zoom() {
    with_test_workspace(module_path!(), "split_float_finishes_with_rexs_focus_and_no_zoom", |ws, app| {
        let mut f = Fixture::new(ws, app, "source");
        start_split(&f, app);
        for step in 0..10 {
            split_step(&mut f, app, step);
        }
        f.finish(app).unwrap();
        ws.update(app, |ws, _, _| assert_eq!(ws.snapshot().raw(), &split_view_after(5))).unwrap();
        f.close(app);
    });
}

#[test]
fn split_faults_stop_at_every_write_and_report_the_observed_prefix() {
    with_test_workspace(
        module_path!(),
        "split_faults_stop_at_every_write_and_report_the_observed_prefix",
        |ws, app| {
            for stage in [0, 2, 4, 6, 8] {
                for (failure, applied) in [
                    (Failure::Refused, false),
                    (Failure::Deadline, false),
                    (Failure::Deadline, true),
                    (Failure::Lost, false),
                    (Failure::Lost, true),
                ] {
                    let mut f = Fixture::with_control(ws, app, "source", |ctl| {
                        if failure == Failure::Deadline { ctl.with_short_reply_deadline() } else { ctl }
                    });
                    start_split(&f, app);
                    for step in 0..stage {
                        split_step(&mut f, app, step);
                    }
                    let id = split_request(&mut f, app, stage);
                    let writes = stage / 2 + usize::from(applied);
                    let visible = split_view_after(writes);
                    if applied {
                        f.peer_view(app, visible.clone());
                    }
                    match failure {
                        Failure::Refused => f.refuse(id.clone()),
                        Failure::Deadline => f.advance(control::test_support::SHORT_REPLY_DEADLINE),
                        Failure::Lost => {
                            drop(f.peer.take());
                            let event = f.runtime.block_on(bounded(f.events.recv())).unwrap();
                            assert!(matches!(event, control::Event::Lost(_)));
                            ws.update(app, |ws, window, cx| ws.on_event(event, window, cx)).unwrap();
                        }
                        _ => unreachable!(),
                    }
                    assert_eq!(f.finish(app).unwrap_err().failure, failure);
                    let moved = [0, 0, 1, 1, 2, 3][writes];
                    ws.update(app, |ws, _, _| {
                    assert_eq!(ws.snapshot().raw(), &visible);
                    let notice = ws.toast.as_ref().unwrap().text.as_ref();
                    if failure == Failure::Refused || applied {
                        assert!(notice.starts_with(&format!("Moved {moved} of 3 panes.")), "{notice}");
                        assert_eq!(notice.contains("The rest are still in their tab."), (1..3).contains(&moved));
                        assert_eq!(notice.contains("All are still in their tab."), moved == 0);
                    } else {
                        assert!(notice.starts_with(&format!("Last seen: {moved} of 3 panes")), "{notice}");
                        assert!(notice.contains("Check the tabs before trying again."));
                    }
                    if stage == 6 && applied && failure == Failure::Deadline {
                        assert_eq!(notice, "Moved 2 of 3 panes. The rest are still in their tab. Rex didn't reply in time. Check the tabs before trying again.");
                    }
                }).unwrap();
                    if failure == Failure::Deadline {
                        f.reply(id, json!({"revision":11+stage/2}));
                    } else if failure == Failure::Lost {
                        f.reconnect_after_loss();
                    }
                    f.close(app);
                }
            }
        },
    );
}

#[test]
fn a_peer_edit_to_the_source_or_float_stops_the_next_split_move() {
    with_test_workspace(module_path!(), "a_peer_edit_to_the_source_or_float_stops_the_next_split_move", |ws, app| {
        for change in ["add", "move", "replace-float"] {
            let mut f = Fixture::new(ws, app, "source");
            start_split(&f, app);
            for step in 0..6 {
                split_step(&mut f, app, step);
            }
            let queued = f.next();
            let mut changed = split_view_after(3);
            changed["revision"] = 14.into();
            match change {
                "add" => {
                    ws.update(app, |ws, _, _| {
                        ws.terminals.install_test_follower("previously-closed");
                    })
                    .unwrap();
                    let tiles = &mut tab(&mut changed, "source")["layers"][0];
                    *tiles = tiled(
                        &["extra", "third", "previously-closed"],
                        split(tiles["layout"].clone(), leaf("previously-closed"), 0.5),
                    );
                }
                "move" => {
                    tab(&mut changed, "source")["layers"][0] = tiled(&["third"], leaf("third"));
                    tab(&mut changed, "spare")["layers"][0] =
                        tiled(&["elsewhere", "extra"], split(leaf("elsewhere"), leaf("extra"), 0.5));
                }
                "replace-float" => tab(&mut changed, "dest")["layers"][1]["layer_id"] = "another-float".into(),
                _ => unreachable!(),
            }
            rex_core::block_view::stamp_rows(&mut changed, rex_core::block_view::UI_REVISION);
            f.peer_view(app, changed.clone());
            f.apply(app, queued);
            assert_eq!(f.finish(app).unwrap_err().failure, Failure::Conflict);
            ws.update(app, |ws, _, _| assert_eq!(ws.snapshot().raw(), &changed)).unwrap();
            f.close(app);
        }
    });
}

#[test]
fn both_routes_apply_rex_views_and_never_resize_the_intermediate_tile() {
    with_test_workspace(
        module_path!(),
        "both_routes_apply_rex_views_and_never_resize_the_intermediate_tile",
        |ws, app| {
            for shown in [false, true] {
                let mut f = Fixture::new(ws, app, if shown { "source" } else { "dest" });
                ws.update(app, |ws, window, cx| {
                    if shown {
                        ws.pick_float_tab_from_palette(window, cx);
                    } else {
                        ws.open_tab_menu(
                            "source",
                            crate::tab_menu::Place::Toolbar,
                            point(px(50.), px(55.)),
                            window,
                            cx,
                        );
                        ws.run_tab_item(crate::tab_menu::Item::Float, window, cx);
                    }
                    ws.command(super::super::Command::FloatTab(None), cx);
                    assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "Another tab is already being floated.");
                })
                .unwrap();
                for step in 0..5 + usize::from(shown) {
                    successful_step(&mut f, app, step, shown);
                    if step + usize::from(!shown) == 3 {
                        ws.update(app, |ws, _, _| {
                            assert!(ws.snapshot().window("source").is_none());
                            assert_eq!(ws.snapshot().active_window_id(), Some("dest"));
                            assert_eq!(
                                ws.snapshot().window("dest").unwrap().tiled_layer().unwrap()["blocks"]
                                    .as_array()
                                    .unwrap()
                                    .len(),
                                3
                            );
                        })
                        .unwrap();
                    }
                }
                f.finish(app).unwrap();
                ws.update(app, |ws, _, _| {
                    assert_eq!(ws.snapshot().raw(), &placed_view(12 + u64::from(shown), true));
                    assert!(!ws.float_tab_blocks_balance("dest"));
                    assert_eq!(ws.history.recent().next().unwrap().tab, "dest");
                })
                .unwrap();
                f.close(app);
            }
        },
    );
}

#[test]
fn disabled_float_rows_do_not_send_requests() {
    with_test_workspace(module_path!(), "disabled_float_rows_do_not_send_requests", |ws, app| {
        let f = Fixture::new(ws, app, "dest");
        ws.update(app, |ws, window, cx| {
            let mut mixed = start_view("dest");
            tab(&mut mixed, "dest")["layers"].as_array_mut().unwrap().push(floating("extra", "minimized"));
            show_test_snapshot(ws, mixed);
            assert!(ws.can_float_tab(None).unwrap_err().contains("Dock or close"));
            ws.open_tab_menu("dest", crate::tab_menu::Place::Toolbar, point(px(50.), px(55.)), window, cx);
            ws.run_tab_item(crate::tab_menu::Item::Float, window, cx);
            assert!(ws.tab_menu_has_keys(), "the disabled menu row did not run");
            ws.close_tab_menu(cx);
            ws.pick_float_tab_from_palette(window, cx);
            assert!(ws.palette.is_some(), "the disabled palette row did not run");
        })
        .unwrap();
        f.close(app);
    });
}

#[test]
fn every_wire_boundary_stops_on_error_deadline_disconnect_or_invalid_reply() {
    with_test_workspace(
        module_path!(),
        "every_wire_boundary_stops_on_error_deadline_disconnect_or_invalid_reply",
        |ws, app| {
            for stage in 0..6 {
                for failure in [Failure::Refused, Failure::Deadline, Failure::Lost, Failure::Stale, Failure::Unreadable]
                {
                    let mut f = Fixture::with_control(ws, app, "source", |ctl| {
                        if failure == Failure::Deadline { ctl.with_short_reply_deadline() } else { ctl }
                    });
                    f.start(app);
                    for step in 0..stage {
                        successful_step(&mut f, app, step, true);
                    }
                    f.submit(app, stage);
                    let id = f.rpc(stage, true);
                    match failure {
                        Failure::Refused => f.refuse(id.clone()),
                        Failure::Deadline => f.advance(control::test_support::SHORT_REPLY_DEADLINE),
                        Failure::Lost => {
                            drop(f.peer.take());
                            let event = f.runtime.block_on(bounded(f.events.recv())).unwrap();
                            assert!(matches!(event, control::Event::Lost(_)));
                            ws.update(app, |ws, window, cx| ws.on_event(event, window, cx)).unwrap();
                        }
                        Failure::Stale => {
                            let mut stale = successful_reply(stage, true);
                            if stage == 1 {
                                stale["view"]["revision"] = 9.into();
                            } else {
                                stale["revision"] = 9.into();
                            }
                            f.reply(id.clone(), stale);
                            if stage % 2 == 1 {
                                let msg = f.next();
                                assert!(matches!(msg, Msg::FloatTab(Update { phase: Phase::Read { .. }, .. })));
                                f.apply(app, msg);
                            }
                        }
                        Failure::Unreadable => {
                            f.reply(id.clone(), json!({"revision":"not a revision"}));
                            if stage % 2 == 1 {
                                let msg = f.next();
                                assert!(matches!(msg, Msg::FloatTab(Update { phase: Phase::Read { .. }, .. })));
                                f.apply(app, msg);
                            }
                        }
                        Failure::Conflict | Failure::NotSent => unreachable!(),
                    }
                    let stop = f.finish(app).unwrap_err();
                    assert_eq!(stop.failure, failure, "stage {stage}");
                    let summary = match stage {
                        0 | 1 => "The tab hasn't moved",
                        2 if failure == Failure::Refused => "The tab hasn't moved",
                        2 => "Moving the pane wasn't confirmed",
                        4 if failure == Failure::Refused => "Rex refused to float the pane",
                        4 if matches!(failure, Failure::Deadline | Failure::Lost) => "The outcome is unknown",
                        3 | 4 => "Pane moved; floating it wasn't confirmed",
                        5 => "the final layout wasn't confirmed",
                        _ => unreachable!(),
                    };
                    assert!(stop.notice().contains(summary), "{stop:?}");
                    ws.update(app, |ws, _, _| {
                        assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), stop.notice());
                    })
                    .unwrap();
                    if failure == Failure::Deadline {
                        f.reply(id, successful_reply(stage, true));
                        if stage == 2 {
                            // An ordinary event can still show the late move, without resizing the tile.
                            ws.update(app, |ws, _, _| ws.on_view(placed_view(12, false))).unwrap();
                        }
                    }
                    f.close(app);
                }
            }
        },
    );
}

#[test]
fn observed_peer_conflicts_between_each_read_and_write_stop_the_job() {
    with_test_workspace(
        module_path!(),
        "observed_peer_conflicts_between_each_read_and_write_stop_the_job",
        |ws, app| {
            for boundary in [2, 4] {
                for change in [
                    "add",
                    "anchor",
                    "pane",
                    "close-anchor",
                    "close-pane",
                    "focus",
                    "active",
                    "announced",
                    "changed-back",
                    "navigation",
                ] {
                    let mut f = Fixture::new(ws, app, "source");
                    f.start(app);
                    for step in 0..boundary {
                        successful_step(&mut f, app, step, true);
                    }
                    let msg = f.next();
                    let moved = boundary == 4;
                    let clean = if moved { placed_view(12, false) } else { successful_reply(1, true)["view"].clone() };
                    let mut changed = clean.clone();
                    let revision = clean["revision"].as_u64().unwrap() + 1;
                    changed["revision"] = revision.into();
                    match change {
                        "add" => {
                            // The new pane's follower is independent of the job's requests.
                            ws.update(app, |ws, _, _| {
                                ws.terminals.install_test_follower("extra");
                            })
                            .unwrap();
                            if moved {
                                // The emptied source tab no longer exists; add a pane to the receiving tile.
                                let tiles = &mut tab(&mut changed, "dest")["layers"][0];
                                *tiles = tiled(
                                    &["keeper", "anchor", "pane", "extra"],
                                    split(tiles["layout"].clone(), leaf("extra"), 0.5),
                                );
                            } else {
                                tab(&mut changed, "source")["layers"][0] =
                                    tiled(&["pane", "extra"], split(leaf("pane"), leaf("extra"), 0.5));
                            }
                        }
                        "anchor" => {
                            let dest = tab(&mut changed, "dest");
                            dest["layers"][0] = if moved {
                                tiled(&["keeper", "pane"], split(leaf("keeper"), leaf("pane"), 0.6))
                            } else {
                                tiled(&["keeper"], leaf("keeper"))
                            };
                            dest["focused_block_id"] = if moved { "pane" } else { "keeper" }.into();
                            tab(&mut changed, "spare")["layers"][0] =
                                tiled(&["elsewhere", "anchor"], split(leaf("elsewhere"), leaf("anchor"), 0.5));
                        }
                        "pane" => {
                            if moved {
                                let dest = tab(&mut changed, "dest");
                                dest["layers"][0] = start_view("dest")["windows"][1]["layers"][0].clone();
                                dest["focused_block_id"] = "anchor".into();
                            } else {
                                changed["windows"].as_array_mut().unwrap().remove(0);
                            }
                            tab(&mut changed, "spare")["layers"][0] =
                                tiled(&["elsewhere", "pane"], split(leaf("elsewhere"), leaf("pane"), 0.5));
                        }
                        "close-anchor" | "close-pane" => {
                            let block = if change == "close-anchor" { "anchor" } else { "pane" };
                            f.event(app, revision, json!({"type":"block_closed", "payload":{"block_id":block}}));
                        }
                        "navigation" => {
                            ws.update(app, |ws, _, _| ws.selecting_focus()).unwrap();
                        }
                        "focus" | "changed-back" => tab(&mut changed, "dest")["focused_block_id"] = "keeper".into(),
                        "active" => changed["active_window_id"] = "spare".into(),
                        "announced" => {}
                        _ => unreachable!("{change}"),
                    }
                    let outstanding = if change == "announced" {
                        Some(f.view_announcement(app, revision))
                    } else {
                        if !matches!(change, "close-anchor" | "close-pane" | "navigation") {
                            f.peer_view(app, changed.clone());
                            if change == "changed-back" {
                                let mut back = clean;
                                back["revision"] = (revision + 1).into();
                                f.peer_view(app, back);
                            }
                        }
                        None
                    };
                    f.apply(app, msg);
                    let stop = f.finish(app).unwrap_err();
                    assert_eq!(stop.failure, Failure::Conflict, "{change} before step {boundary}");
                    let notice = if moved {
                        "The tabs or focus changed. Pane moved; floating it wasn't confirmed. Check the destination tab."
                    } else {
                        "The tabs or focus changed. The tab hasn't moved."
                    };
                    assert_eq!(stop.notice(), notice, "{change} before step {boundary}");
                    ws.update(app, |ws, _, _| assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), notice)).unwrap();
                    if let Some(id) = outstanding {
                        f.reply(id, changed);
                        let msg = f.next();
                        assert!(matches!(msg, Msg::Refreshed { .. }));
                        f.apply(app, msg);
                    }
                    f.close(app);
                }
            }
        },
    );
}

#[test]
fn a_pending_change_or_invalid_ticket_blocks_selection_on_its_ui_turn() {
    with_test_workspace(
        module_path!(),
        "a_pending_change_or_invalid_ticket_blocks_selection_on_its_ui_turn",
        |ws, app| {
            for change in ["switch", "transfer", "reorder", "navigation", "same-id-landing", "destroyed"] {
                let mut f = Fixture::new(ws, app, "source");
                f.start(app);
                let msg = f.next();
                assert!(matches!(msg, Msg::FloatTab(Update { phase: Phase::Submit { step: 0, .. }, .. })));
                ws.update(app, |ws, _, _| match change {
                    "switch" => ws.switches.attempt = Some(1),
                    "transfer" => ws.tab_transfers.start_new_window(crate::workspace::transfer_tab::Stamp {
                        incarnation: ws.incarnation(),
                        connection: ws.accepted_epoch(),
                    }),
                    "reorder" => {
                        ws.tab_reorder.submit(
                            SESSION.into(),
                            crate::workspace::TabMove { tab: "spare".into(), before: Some("dest".into()) },
                        );
                    }
                    "navigation" => ws.reset_navigation(),
                    "same-id-landing" => {
                        let direct = ws.last_direct_epoch();
                        assert_eq!(ws.view_floor(), 10);
                        show_test_session(ws, SESSION);
                        assert_eq!(ws.last_direct_epoch(), direct);
                        assert_eq!(ws.view_floor(), 0);
                    }
                    "destroyed" => assert!(ws.displayed.mark_destroyed(SESSION)),
                    _ => unreachable!(),
                })
                .unwrap();
                f.apply(app, msg);
                assert_eq!(f.finish(app).unwrap_err().failure, Failure::Conflict, "{change}");
                f.close(app);
            }
        },
    );
}

#[test]
fn an_outdated_direct_stamp_invalidates_an_otherwise_current_float_plan() {
    with_test_workspace(
        module_path!(),
        "an_outdated_direct_stamp_invalidates_an_otherwise_current_float_plan",
        |ws, app| {
            let fixture = Fixture::new(ws, app, "source");
            ws.update(app, |ws, _, _| {
                let mut plan = ws.plan_float_tab(Some("source")).unwrap();
                assert!(ws.float_tab_current(&plan));
                plan.ticket.direct -= 1;
                assert!(!ws.float_tab_current(&plan));
            })
            .unwrap();
            fixture.close(app);
        },
    );
}

#[test]
fn a_pane_drop_blocks_floating_while_queued_in_flight_or_awaiting_its_view_handoff() {
    with_test_workspace(
        module_path!(),
        "a_pane_drop_blocks_floating_while_queued_in_flight_or_awaiting_its_view_handoff",
        |ws, app| {
            for cross_tab in [false, true] {
                let mut f = Fixture::new(ws, app, "dest");
                f.start(app);
                let float_submit = f.next();
                ws.update(app, |ws, window, _| {
                    ws.surface.stage_window = Some("dest".into());
                    ws.note_stage_frame(window);
                    let at = point(px(1.), px(1.));
                    assert!(ws.arm_tiled_drag("keeper".into(), at));
                    let Some(Drag::Tiled(capture)) = ws.surface.drag.take() else { panic!("expected tiled capture") };
                    let target = if cross_tab {
                        Target::Tab { window: "spare".into() }
                    } else {
                        Target::Tile { window: "dest".into(), block: "anchor".into(), zone: Zone::Middle }
                    };
                    ws.enqueue_pane_drop(&capture, target, at);
                    assert!(ws.ordered_tx.as_ref().unwrap().pane_drop_pending(), "queued");
                    assert_eq!(ws.shown_pane_drop_pending(), cross_tab);
                })
                .unwrap();
                f.apply(app, float_submit);
                assert_eq!(f.finish(app).unwrap_err().failure, Failure::Conflict);

                // This read belongs to the drop. Float Tab must not send anything.
                let id = f.request("session.view", json!({"session_id":SESSION}));
                let assert_blocked = |ws: &Workspace, in_queue| {
                    assert_eq!(ws.ordered_tx.as_ref().unwrap().pane_drop_pending(), in_queue);
                    assert_eq!(
                        ws.can_float_tab(Some("source")),
                        Err("Wait for the current tab or pane change to finish.")
                    );
                };
                ws.update(app, |ws, _, _| assert_blocked(ws, true)).unwrap();
                if cross_tab {
                    f.reply(id, start_view("dest"));
                    let ready = f.next();
                    assert!(matches!(ready, Msg::PaneDrop(DropUpdate::Ready { .. })));
                    // Decline authorization without a write, but hold the cross-tab UI completion.
                    drop(ready);
                    let finished = f.next();
                    assert!(matches!(
                        finished,
                        Msg::PaneDrop(DropUpdate::CrossFinished { view: CrossView::Skipped, .. })
                    ));
                    ws.update(app, |ws, _, _| {
                        assert!(ws.shown_pane_drop_pending());
                        assert!(!ws.focus_order.pending(ws.accepted_epoch()));
                        assert_blocked(ws, false);
                    })
                    .unwrap();
                    f.apply(app, finished);
                } else {
                    f.refuse(id);
                    assert!(matches!(f.next(), Msg::PaneDrop(DropUpdate::Failed { .. })));
                }
                ws.update(app, |ws, _, _| assert_eq!(ws.can_float_tab(Some("source")), Ok(()))).unwrap();
                f.close(app);
            }
        },
    );
}

#[test]
fn stale_replies_after_reconnect_or_replacement_cannot_post_or_write() {
    with_test_workspace(
        module_path!(),
        "stale_replies_after_reconnect_or_replacement_cannot_post_or_write",
        |ws, app| {
            for reconnect in [true, false] {
                let mut f = Fixture::new(ws, app, "dest");
                f.start(app);
                successful_step(&mut f, app, 0, false);
                f.submit(app, 1);
                let move_id = f.rpc(1, false);
                f.reply(move_id.clone(), json!({"revision":11}));
                f.submit(app, 2);
                let read_id = f.rpc(2, false);
                f.reply(read_id, placed_view(11, false));
                let held = f.next();
                assert!(matches!(held, Msg::FloatTab(Update { phase: Phase::Read { .. }, .. })));
                let original = f.ctl.connection();
                let mut replacement_peer = None;
                let replacement = if reconnect {
                    drop(f.peer.take());
                    let event = f.runtime.block_on(bounded(f.events.recv())).unwrap();
                    assert!(matches!(event, control::Event::Lost(_)));
                    f.reconnect_after_loss();
                    assert_ne!(original, f.ctl.connection());
                    // The previous socket's apparent success cannot authorize on the new one.
                    f.reply(move_id, json!({"revision":11}));
                    f.ctl.clone()
                } else {
                    let (ctl, _events, peer) = f.runtime.block_on(connect_test_peer(&f.listener));
                    assert_eq!(original, ctl.connection());
                    replacement_peer = Some(peer);
                    ctl
                };
                ws.update(app, |ws, _, _| {
                    if reconnect {
                        crate::workspace::tests::accept_test_terminal_generation(ws, true);
                    } else {
                        bootstrap_test_control(ws, replacement.clone(), original);
                    }
                    ws.toast("Current workspace", false);
                })
                .unwrap();
                f.apply(app, held);
                assert!(f.finish(app).is_err());
                ws.update(app, |ws, _, _| {
                    let mut expected = start_view("dest");
                    rex_core::block_view::stamp_rows(&mut expected, rex_core::block_view::UI_REVISION);
                    assert_eq!(ws.snapshot().raw(), &expected);
                    assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "Current workspace");
                })
                .unwrap();
                if let Some(peer) = &mut replacement_peer {
                    f.runtime.block_on(expect_barrier(&replacement, peer));
                    replacement.close();
                }
                f.close(app);
            }
        },
    );
}

#[test]
fn a_request_rejected_before_submission_does_not_claim_an_unreadable_reply() {
    with_test_workspace(
        module_path!(),
        "a_request_rejected_before_submission_does_not_claim_an_unreadable_reply",
        |ws, app| {
            let f = Fixture::new(ws, app, "dest");
            let error =
                f.runtime.block_on(f.ctl.request_on_connection(f.ctl.connection() + 1, MOVE, json!({}))).unwrap_err();
            let failure = Failure::rpc(&error);
            assert_eq!(failure, Failure::NotSent);
            assert_eq!(
                Stop { confirmed: None, pending: Some(Write::Move), failure }.notice(),
                "The connection to Rex changed before the request was sent. The tab hasn't moved."
            );
            f.close(app);
        },
    );
}

#[test]
fn mixed_and_unadvertised_tabs_send_nothing() {
    with_test_workspace(module_path!(), "mixed_and_unadvertised_tabs_send_nothing", |ws, app| {
        let f = Fixture::new(ws, app, "dest");
        ws.update(app, |ws, _, cx| {
            let mut raw = start_view("dest");
            tab(&mut raw, "source")["layers"].as_array_mut().unwrap().push(floating("extra", "normal"));
            show_test_snapshot(ws, raw);
            assert!(ws.can_float_tab(Some("source")).unwrap_err().contains("Dock or close"));
            ws.float_tab(Some("source"), cx);
            show_test_snapshot(ws, start_view("dest"));
            ws.pane_drop_methods = None;
            assert!(ws.can_float_tab(Some("source")).unwrap_err().contains("doesn't support"));
            ws.float_tab(Some("source"), cx);
        })
        .unwrap();
        f.close(app);
    });
}

#[test]
fn undo_close_after_floating_still_restores_the_earlier_close() {
    with_test_workspace(module_path!(), "undo_close_after_floating_still_restores_the_earlier_close", |ws, app| {
        let mut f = Fixture::new(ws, app, "dest");
        ws.update(app, |ws, _, _| {
            ws.queue_undoable_close(
                ws.accepted_epoch(),
                "block.close",
                json!({"session_id":SESSION,"block_id":"previously-closed"}),
            );
        })
        .unwrap();
        let mut before_close = start_view("dest");
        before_close["revision"] = 9.into();
        tab(&mut before_close, "spare")["layers"][0] =
            tiled(&["elsewhere", "previously-closed"], split(leaf("elsewhere"), leaf("previously-closed"), 0.5));
        let id = f.request("session.attach", json!({"session_id":SESSION}));
        f.reply(id, json!({"view":before_close}));
        let closed = json!({"session_id":SESSION,"block_id":"previously-closed","undoable_for_secs":60});
        let id = f.request("block.close", closed.clone());
        f.reply(id, json!({"revision":10}));
        f.start(app);
        for step in 0..5 {
            successful_step(&mut f, app, step, false);
        }
        f.finish(app).unwrap();
        ws.update(app, |ws, _, cx| ws.undo_close(cx)).unwrap();
        let undo = f.request("client.undo_close", json!({}));
        let restored = json!({"session_id":closed["session_id"],"window_id":"spare","block_id":closed["block_id"]});
        assert_eq!(
            session::close::restored(Ok(restored.clone())).unwrap().unwrap().block,
            Some("previously-closed".into())
        );
        f.reply(undo, restored);
        assert!(matches!(f.next(), Msg::UndoFinished { outcome: UndoOutcome::RestoredPane { session, block }, .. }
                if session == SESSION && block == "previously-closed"));
        f.close(app);
    });
}
