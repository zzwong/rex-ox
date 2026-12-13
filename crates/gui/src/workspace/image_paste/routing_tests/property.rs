use std::time::Instant;

use futures::FutureExt as _;
use gpui_kit::{TestApp, WindowHandle};

use super::*;
use crate::{
    property::{SplitMix64, check, seeds},
    workspace::tests::open_test_workspace,
};

const SUITE: &str = "workspace pane input";
const BARRIER: &str = "fixture.after-pane-input";

#[derive(Clone, Copy, Debug)]
enum Action {
    Next,
    Click(&'static str),
    Paste,
    Key(&'static str),
}
use Action::*;

#[derive(Debug, PartialEq, Eq)]
enum Sent {
    Next,
    Click(String),
    Text(String, String),
    Key(String, Value),
    Upload(String),
    View,
    Barrier,
    Unexpected(Value),
}

fn pump_until<T>(app: &mut TestApp, peer: &Peer, mut ready: impl FnMut(&mut TestApp) -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        app.run_until_parked();
        peer.rt.block_on(tokio::task::yield_now());
        if let Some(result) = ready(app) {
            return Some(result);
        }
    }
    None
}

fn next(app: &mut TestApp, peer: &mut Peer) -> Option<Value> {
    // Poll both executors because the worker may be waiting for the workspace's
    // view or clipboard completion before it can send anything.
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        app.run_until_parked();
        if let Some(frame) = peer.rt.block_on(async {
            tokio::task::yield_now().await;
            peer.socket.next().now_or_never()
        }) {
            let frame = frame.unwrap().unwrap().into_text().unwrap();
            return Some(serde_json::from_str(frame.as_str()).unwrap());
        }
    }
    None
}

fn expect(
    app: &mut TestApp,
    peer: &mut Peer,
    seed: u64,
    trace: impl std::fmt::Debug,
    focus: &str,
    expected: Sent,
) -> Value {
    let request = next(app, peer);
    let actual = request.as_ref().map(|request| {
        let payload = &request["payload"];
        let block = || payload["block_id"].as_str().unwrap_or(focus).to_owned();
        let explicit_block = || payload["block_id"].as_str().unwrap_or("missing block").to_owned();
        match request["method"].as_str() {
            Some("session.focus_next_pane") => Sent::Next,
            Some("session.focus_block") => Sent::Click(explicit_block()),
            Some("block.method") if payload["method"] == "write" => {
                Sent::Text(explicit_block(), payload["args"]["data"].as_str().unwrap().into())
            }
            Some("client.key") => Sent::Key(block(), payload["key"].clone()),
            Some("com.superlogical.terminal.upload_begin") => Sent::Upload(explicit_block()),
            Some("session.view") => Sent::View,
            Some(BARRIER) => Sent::Barrier,
            _ => Sent::Unexpected(request.clone()),
        }
    });
    check(SUITE, seed, trace, Some(expected), actual);
    request.unwrap()
}

fn text_trace(app: &mut TestApp, seed: u64, actions: &[Action], one_pane: bool, rng: &mut SplitMix64) {
    let mut peer = Peer::new();
    let workspace = app.update(|cx| open_test_workspace(peer.rt.handle(), cx));
    let reads = Rc::new(Cell::new(0));
    let mut gates = VecDeque::new();
    let mut selections = VecDeque::new();
    for _ in actions.iter().filter(|a| matches!(a, Paste)) {
        let (release, read) = oneshot::channel();
        gates.push_back(release);
        selections.push_back(Selection::Text(fake_source(read)));
    }
    app.update(|cx| {
        let reads = reads.clone();
        let selections = RefCell::new(selections);
        cx.set_global(FakeReader(Box::new(move || {
            reads.set(reads.get() + 1);
            selections.borrow_mut().pop_front().expect("unexpected clipboard read")
        })));
        workspace
            .update(cx, |ws, window, cx| {
                peer.install(ws);
                start_ordered(ws, &peer.ctl);
                if one_pane {
                    let mut snapshot = ws.snapshot().raw().clone();
                    snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().pop();
                    crate::workspace::tests::show_test_snapshot(ws, snapshot);
                }
                for &action in actions {
                    match action {
                        Next => ws.command_in(Command::CyclePane(true), window, cx),
                        Click(pane) => ws.focus_pane(pane, cx),
                        Paste => ws.command_in(Command::Paste, window, cx),
                        Key(key) => ws.send_key(RexKey::named(key), cx),
                    }
                }
                ws.call_ordered(BARRIER, json!({}));
            })
            .unwrap();
    });

    check(SUITE, seed, (one_pane, actions), gates.len(), reads.get());
    let (mut focus, mut revision) = (A, 1);
    for (i, &action) in actions.iter().enumerate() {
        let prefix = (one_pane, &actions[..=i]);
        match action {
            Next | Click(_) => {
                let (request, after) = match action {
                    Next => (Sent::Next, if one_pane || focus == B { A } else { B }),
                    Click(pane) => (Sent::Click(pane.into()), pane),
                    _ => unreachable!(),
                };
                let request = expect(app, &mut peer, seed, prefix, focus, request);
                focus = after;
                revision += 1;
                let mut show =
                    || app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, focus, revision, cx)).unwrap());
                let view_first = rng.index(2) == 0;
                if view_first {
                    show();
                }
                peer.reply(&request, json!({"payload": {"revision": revision}}));
                if !view_first {
                    show();
                }
            }
            Paste => {
                let text = format!("paste-{seed}-{i}-é");
                gates.pop_front().unwrap().send(Ok(text.clone().into_bytes())).unwrap();
                let write = expect(app, &mut peer, seed, prefix, focus, Sent::Text(focus.into(), text));
                peer.reply(&write, json!({"payload": {}}));
            }
            Key(key) => {
                let frame =
                    expect(app, &mut peer, seed, prefix, focus, Sent::Key(focus.into(), RexKey::named(key).to_json()));
                peer.reply(&frame, json!({"payload": {}}));
            }
        }
    }
    let barrier = expect(app, &mut peer, seed, actions, focus, Sent::Barrier);
    peer.reply(&barrier, json!({"payload": {}}));
    close_window(workspace, app);
}

#[derive(Clone, Copy, Debug)]
enum ImageEnd {
    Refused,
    PaneClosed,
    SessionChanged,
    ConnectionChanged,
}

fn image_trace(app: &mut TestApp, seed: u64, end: ImageEnd) {
    let mut peer = Peer::new();
    let workspace = app.update(|cx| open_test_workspace(peer.rt.handle(), cx));
    let (release, read) = oneshot::channel();
    let started = Rc::new(Cell::new(false));
    app.update(|cx| {
        let started = started.clone();
        let source = Source::Fake(Box::pin(async move {
            started.set(true);
            read.await.unwrap()
        }));
        fake_reader(cx, [Selection::Image(ImageFormat::Png, source)]);
        cx.write_to_clipboard(ClipboardItem::new_string("must not fall back".into()));
        workspace
            .update(cx, |ws, window, cx| {
                peer.install(ws);
                ws.terminals.lift_test_tombstones();
                ws.command_in(Command::Paste, window, cx);
            })
            .unwrap();
    });
    check(SUITE, seed, end, Some(()), pump_until(app, &peer, |_| started.get().then_some(())));
    app.update(|cx| {
        workspace
            .update(cx, |ws, _, _| match end {
                ImageEnd::Refused => {
                    let mut snapshot = ws.snapshot().raw().clone();
                    snapshot["windows"][0]["focused_block_id"] = json!(B);
                    crate::workspace::tests::show_test_snapshot(ws, snapshot);
                }
                ImageEnd::PaneClosed => {
                    ws.terminals.control_closed(A);
                }
                ImageEnd::SessionChanged => crate::workspace::tests::show_test_session(ws, "fixture-other"),
                ImageEnd::ConnectionChanged => crate::workspace::tests::accept_test_later_handshake(ws),
            })
            .unwrap()
    });
    release.send(Ok(PNG.to_vec())).unwrap();
    if matches!(end, ImageEnd::Refused) {
        let upload = expect(app, &mut peer, seed, end, B, Sent::Upload(A.into()));
        peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
    }
    let idle = pump_until(app, &peer, |app| {
        app.update(|cx| workspace.update(cx, |ws, _, _| ws.image_paste.start().is_ok().then_some(())).unwrap())
    });
    check(SUITE, seed, end, Some(()), idle);
    peer.ctl.send(BARRIER, json!({}));
    expect(app, &mut peer, seed, end, A, Sent::Barrier);
    close_window(workspace, app);
}

fn failed_paste_trace(app: &mut TestApp, seed: u64, hold_reply: bool, rng: &mut SplitMix64) {
    let budget = 24;
    let mut peer = Peer::with_limit(512 + SESSION.len() + A.len() + budget);
    let workspace = app.update(|cx| open_test_workspace(peer.rt.handle(), cx));
    let (release, read) = oneshot::channel();
    let (report, mut reports) = mpsc::unbounded_channel();
    let unit = ["é", "日"][rng.index(2)];
    let piece = unit.repeat(budget / unit.len());
    let fixture = format!("{piece}{piece}{unit}");
    let trace = ("Paste → Enter", hold_reply, &fixture);
    app.update(|cx| {
        fake_reader(cx, [Selection::Text(fake_source(read))]);
        workspace
            .update(cx, |ws, window, cx| {
                peer.install(ws);
                ws.input = Some(TerminalInput::new(peer.ctl.clone(), ws.rt.clone(), move |msg| {
                    let _ = report.send(msg);
                }));
                start_ordered(ws, &peer.ctl);
                ws.command_in(Command::Paste, window, cx);
                ws.send_key(RexKey::named("enter"), cx);
                ws.call_ordered(BARRIER, json!({}));
            })
            .unwrap();
    });
    release.send(Ok(fixture.as_bytes().to_vec())).unwrap();
    let first = expect(app, &mut peer, seed, trace, A, Sent::Text(A.into(), piece.clone()));
    peer.reply(&first, json!({"payload": {}}));
    let second = expect(app, &mut peer, seed, trace, A, Sent::Text(A.into(), piece));
    if !hold_reply {
        peer.reply(&second, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
    }
    let wait = if hold_reply { Duration::from_secs(17) } else { WAIT };
    let report = peer.rt.block_on(async {
        // The peer has received the write. Advance only the withheld reply's
        // deadline so the late reply and recovery still use real socket time.
        if hold_reply {
            tokio::time::pause();
        }
        let result = tokio::time::timeout(wait, reports.recv()).await;
        if hold_reply {
            tokio::time::resume();
        }
        result.ok().flatten()
    });
    check(
        SUITE,
        seed,
        trace,
        Some((true, hold_reply)),
        report.as_ref().map(|r| (r.contains("terminal input was dropped"), r.contains("may still arrive"))),
    );
    if hold_reply {
        // This was submitted. The remaining bytes and Enter were not.
        peer.reply(&second, json!({"payload": {}}));
    }
    let view = expect(app, &mut peer, seed, trace, A, Sent::View);
    peer.reply_with_focus(&view, A);
    let barrier = expect(app, &mut peer, seed, trace, A, Sent::Barrier);
    peer.reply(&barrier, json!({"payload": {}}));
    close_window(workspace, app);
}

fn close_window(workspace: WindowHandle<Workspace>, app: &mut TestApp) {
    app.update(|cx| workspace.update(cx, |_, window, _| window.remove_window()).unwrap());
}

#[::core::prelude::v1::test]
fn property_workspace_paste_routing() {
    with_test_clipboard_workspace(module_path!(), "property_workspace_paste_routing", |_, app| {
        for seed in seeds(16) {
            let mut rng = SplitMix64(seed);
            // Each seed drives a mandatory trace and a short generated legal sequence.
            let (mandatory, one_pane): (&[Action], _) = match seed % 4 {
                0 => (&[Next, Paste, Key("enter")], false),
                1 => (&[Next, Click(A), Paste], false),
                2 => (&[Paste, Next, Key("x")], false),
                _ => (&[Next, Paste, Key("enter")], true),
            };
            text_trace(app, seed, mandatory, one_pane, &mut rng);
            let navigation = if rng.index(2) == 0 { Next } else { Click(B) };
            let mut actions = vec![navigation, Click(A), Key("enter")];
            // Click A only after a pending move away; clicking the settled A is a no-op.
            actions.insert(rng.index(3), Paste);
            text_trace(app, seed, &actions, false, &mut rng);
            let end = [ImageEnd::Refused, ImageEnd::PaneClosed, ImageEnd::SessionChanged, ImageEnd::ConnectionChanged];
            image_trace(app, seed, end[(seed % 4) as usize]);
            failed_paste_trace(app, seed, seed == 0, &mut rng);
        }
    });
}
