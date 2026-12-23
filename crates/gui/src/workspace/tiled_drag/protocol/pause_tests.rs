//! Where keys go at each step of a drop into a new tab.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use futures::{SinkExt, StreamExt};
use ghostty_vt::{Terminal, terminal::Options};
use gpui_kit::{App, WindowHandle, point, px};
use rex_core::{
    control::{self, Control},
    keys::RexKey,
    pane::Pane,
};
use tokio::{runtime::Runtime, time::timeout};
use tokio_tungstenite::tungstenite::Message;

use super::{
    super::hover,
    tests::{SESSION, bounded, start},
    *,
};
use crate::workspace::tests::{
    TestPeer, accept_test_peer, accept_test_terminal_generation, bootstrap_test_display, connect_test_peer,
    drag_resize::{next_request, reply},
    install_test_mirror, install_test_switch, install_test_terminal_control, seed_test_terminal_follower,
    show_test_snapshot, with_test_workspace,
};

const QUIET: Duration = Duration::from_millis(35);
const WAIT: Duration = Duration::from_secs(5);
const STEPS: [&str; 4] = [NEW_WINDOW, MOVE, CLOSE, FOCUS];

type Stage = WindowHandle<Workspace>;

fn tab(id: &str, focused: &str, blocks: &[&str]) -> Value {
    let layout = blocks.iter().rev().fold(Value::Null, |rest, id| {
        if rest.is_null() {
            json!({"block_id": id})
        } else {
            json!({"split": {"direction": "horizontal", "ratio": 0.5, "before": {"block_id": id}, "after": rest}})
        }
    });
    let blocks: Vec<_> = blocks.iter().map(|id| json!({"block_id": id, "ui": ["terminal"]})).collect();
    json!({"window_id": id, "focused_block_id": focused, "layers": [{"kind": "tiled", "layout": layout, "blocks": blocks}]})
}

fn view(revision: u64, active: &str, windows: &[Value]) -> Value {
    json!({"session_id": SESSION, "revision": revision, "active_window_id": active, "windows": windows})
}

fn before() -> Value {
    let windows = [
        tab("tab", "shown", &["shown", "source", "second"]),
        tab("peer-tab", "peer", &["peer"]),
        tab("own-tab", "own", &["own"]),
    ];
    view(4, "tab", &windows)
}

fn split_off(revision: u64, active: &str, new_tab: &[&str]) -> Value {
    view(
        revision,
        active,
        &[
            tab("tab", "shown", &["shown", "second"]),
            tab("peer-tab", "peer", &["peer"]),
            tab("own-tab", "own", &["own"]),
            tab("new-tab", new_tab[0], new_tab),
        ],
    )
}

fn focus_of(view: &Value) -> String {
    SessionView::of(view).active_window().unwrap().focused_block_id().unwrap().to_owned()
}

/// One workspace, and a server whose replies and announcements the test releases.
struct Lab {
    rt: Runtime,
    ctl: Control,
    listener: tokio::net::TcpListener,
    events: mpsc::UnboundedReceiver<control::Event>,
    peer: TestPeer,
    msgs: mpsc::UnboundedReceiver<Msg>,
    server: Value,
    painted: String,
    waiting: VecDeque<Value>,
    mutations: Vec<String>,
}

impl Lab {
    fn start(stage: Stage, app: &mut App, short: bool) -> Self {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(async { tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap() });
        let (ctl, events, peer) = rt.block_on(connect_test_peer(&listener));
        let ctl = if short { ctl.with_short_reply_deadline() } else { ctl };
        let msgs = stage
            .update(app, |ws, window, cx| {
                install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                let connection = ctl.connection();
                bootstrap_test_display(ws, SESSION, connection);
                show_test_snapshot(ws, before());
                ws.settle_pane_availability();
                ws.theme_delivery.suspend();
                let mut methods = MethodCache::test_methods(ws.incarnation(), connection);
                methods.methods.extend([NEW_WINDOW, CLOSE].map(str::to_owned));
                methods.set_shell(true);
                ws.pane_drop_methods = Some(methods);
                let (tx, results, _) = rt.block_on(async { start(&ctl, ws.incarnation()) });
                ws.ordered_tx = Some(tx);
                let (msg_tx, msgs) = mpsc::unbounded_channel();
                ws.msg_tx = msg_tx.clone();
                rt.spawn(forward(results, msg_tx));
                ws.surface.focus.focus(window, cx);
                msgs
            })
            .unwrap();
        let mut lab = Self {
            rt,
            ctl,
            listener,
            events,
            peer,
            msgs,
            server: before(),
            painted: String::new(),
            waiting: VecDeque::new(),
            mutations: Vec::new(),
        };
        lab.paint(stage, app);
        assert!(lab.key(stage, app));
        lab
    }

    /// Shows `own-tab` in its own window.
    fn open_window(&mut self, stage: Stage, app: &mut App) -> SurfaceKey {
        let token = stage
            .update(app, |ws, _, cx| {
                ws.open_test_presenter("own-tab", cx);
                ws.presented_tab("own-tab").unwrap()
            })
            .unwrap();
        self.pump(stage, app);
        assert!(self.key(stage, app), "the main window keeps typing in its own tab");
        SurfaceKey::Presenter(token)
    }

    fn drop_on(stage: Stage, app: &mut App, source: &str, target: Target) {
        stage
            .update(app, |ws, _, _| {
                let at = point(px(0.), px(0.));
                let capture = Capture {
                    surface: SurfaceKey::Main,
                    connection: ws.accepted_epoch(),
                    incarnation: ws.incarnation(),
                    session: SESSION.into(),
                    hover: hover::Hover::new("tab".into()),
                    painted_tab: true,
                    window: "tab".into(),
                    source: source.into(),
                    navigation: ws.navigation,
                    focus_before_drag: ws.location(),
                    area: ws.surface.stage_area,
                    title: source.to_owned().into(),
                    rename_on_click: false,
                    press: at,
                    pointer: Some(at),
                    started: true,
                    other_button_released: false,
                };
                let queued = ws.pane_drop_pending.next();
                ws.enqueue_pane_drop(&capture, target, at);
                assert_eq!(ws.pane_drop_pending.next(), queued + 1, "the drop must be queued");
            })
            .unwrap();
    }

    /// Drops the pane and answers up to the request that makes the new tab.
    fn begin(stage: Stage, app: &mut App, short: bool) -> (Self, Value) {
        Self::start(stage, app, short).begin_drop(stage, app)
    }

    fn begin_drop(mut self, stage: Stage, app: &mut App) -> (Self, Value) {
        // With another window open, the main window already waits for the whole drop.
        let alone = !stage.read(app).unwrap().has_presenter_windows();
        Self::drop_on(stage, app, "source", Target::NewTab);
        assert_eq!(self.key(stage, app), alone);
        self.read();
        self.pump(stage, app);
        let creators = self.call("block_creator.list");
        self.answer(&creators, json!({"creators": [{"flavors": [{"flavor": session::SHELL_FLAVOR}]}]}));
        let create = self.call(NEW_WINDOW);
        assert_eq!(self.key(stage, app), alone);
        (self, create)
    }

    /// Runs the drop up to the request for `until`, which the server has not seen yet.
    fn run_to(stage: Stage, app: &mut App, short: bool, until: &str) -> (Self, Value) {
        Self::start(stage, app, short).run_drop_to(stage, app, until)
    }

    fn run_drop_to(self, stage: Stage, app: &mut App, until: &str) -> (Self, Value) {
        let (mut lab, mut call) = self.begin_drop(stage, app);
        for (method, revision, new_tab) in
            [(NEW_WINDOW, 5, &["holder"][..]), (MOVE, 6, &["holder", "source"]), (CLOSE, 7, &["source"])]
        {
            if method != NEW_WINDOW {
                call = lab.call(method);
            }
            if method == until {
                return (lab, call);
            }
            let mut after = split_off(revision, "tab", new_tab);
            if method == NEW_WINDOW {
                after["windows"][0] = before()["windows"][0].clone();
            }
            let result = json!({"window_id": "new-tab", "block_ids": ["holder"]});
            lab.answer(&call, if method == NEW_WINDOW { result } else { json!({}) });
            lab.server = after;
            lab.pump_until(stage, app, |ws| ws.pane_drop_pauses_input());
            lab.announce(stage, app);
            lab.refresh(stage, app);
        }
        assert_eq!(until, FOCUS);
        let call = lab.call(FOCUS);
        assert_eq!(call["payload"], json!({"session_id": SESSION, "block_id": "source"}));
        (lab, call)
    }

    fn receive(&mut self) -> Value {
        let call = self.rt.block_on(next_request(&mut self.peer));
        let method = call["method"].as_str().unwrap();
        if STEPS.contains(&method) {
            self.mutations.push(method.to_owned());
        }
        call
    }

    fn call(&mut self, method: &str) -> Value {
        if let Some(at) = self.waiting.iter().position(|call| call["method"] == method) {
            return self.waiting.remove(at).unwrap();
        }
        loop {
            let call = self.receive();
            if call["method"] == method {
                return call;
            }
            assert_ne!(call["method"], "client.key", "{call}");
            self.waiting.push_back(call);
        }
    }

    fn answer(&mut self, call: &Value, result: Value) {
        self.rt.block_on(reply(&mut self.peer, call["id"].clone(), result));
    }

    fn refuse(&mut self, call: &Value) {
        let error =
            json!({"type": "response", "id": call["id"], "error": {"code": "refused", "message": "fixture refused"}});
        self.rt.block_on(self.peer.send(Message::text(error.to_string()))).unwrap();
    }

    fn read(&mut self) {
        let call = self.call(VIEW);
        self.answer(&call, self.server.clone());
    }

    fn pump(&mut self, stage: Stage, app: &mut App) {
        while let Ok(Some(msg)) = self.rt.block_on(async { timeout(QUIET, self.msgs.recv()).await }) {
            stage
                .update(app, |ws, _, cx| {
                    for block in ["shown", "source", "second", "peer", "own", "holder"] {
                        mirror(ws, block);
                    }
                    ws.on_msg(msg, cx);
                })
                .unwrap();
        }
    }

    fn pump_until(&mut self, stage: Stage, app: &mut App, done: impl Fn(&Workspace) -> bool) {
        let until = Instant::now() + WAIT;
        while !done(stage.read(app).unwrap()) {
            assert!(Instant::now() < until, "the window never handled the reply");
            self.pump(stage, app);
        }
    }

    fn paint(&mut self, stage: Stage, app: &mut App) {
        self.painted = stage
            .update(app, |ws, _, _| {
                for block in ["shown", "source", "second", "peer", "own", "holder"] {
                    mirror(ws, block);
                }
                let focus = focus_of(ws.snapshot().raw());
                if let Some(frame) = ws.displayed.painted(Some(focus.clone())) {
                    ws.displayed.finish_focus_frame(frame);
                }
                focus
            })
            .unwrap();
    }

    fn announce(&mut self, stage: Stage, app: &mut App) {
        let revision = self.server["revision"].clone();
        stage
            .update(app, |ws, window, cx| {
                let event = control::Event::Server {
                    connection: ws.accepted_epoch(),
                    seq: revision.as_u64().unwrap(),
                    received_at: Instant::now(),
                    event: json!({"type": "session_event", "payload": {"session_id": SESSION, "event": {
                        "type": "session_view_changed", "payload": {"revision": revision},
                    }}}),
                };
                ws.on_event(event, window, cx);
            })
            .unwrap();
    }

    /// Answers every read now waiting, then lets the window install and paint the result.
    fn refresh(&mut self, stage: Stage, app: &mut App) {
        loop {
            while self.waiting.iter().any(|call| call["method"] == VIEW) {
                self.read();
            }
            let Some(call) = self.poll() else { break };
            assert_ne!(call["method"], "client.key", "{call}");
            self.waiting.push_back(call);
        }
        let revision = self.server["revision"].as_u64().unwrap();
        self.pump_until(stage, app, |ws| ws.view_floor() == revision);
        self.pump(stage, app);
        self.key(stage, app);
        self.paint(stage, app);
    }

    fn poll(&mut self) -> Option<Value> {
        let text = self.rt.block_on(async {
            loop {
                match timeout(QUIET, self.peer.next()).await.ok()??.ok()? {
                    Message::Text(text) => return Some(text),
                    _ => continue,
                }
            }
        })?;
        let call: Value = serde_json::from_str(&text).unwrap();
        let method = call["method"].as_str().unwrap();
        if STEPS.contains(&method) {
            self.mutations.push(method.to_owned());
        }
        Some(call)
    }

    /// Types one key and says whether it was sent. A sent key must reach the painted pane.
    fn key(&mut self, stage: Stage, app: &mut App) -> bool {
        stage.update(app, |ws, _, cx| ws.send_key(RexKey::typed('x'), cx)).unwrap();
        let mut sent = false;
        while let Some(call) = self.poll() {
            if call["method"] == "client.key" {
                let to = call["payload"]["block_id"].as_str().map_or_else(|| focus_of(&self.server), str::to_owned);
                assert_eq!(to, self.painted, "the key must reach the pane on screen");
                self.answer(&call, json!({"handled": false}));
                sent = true;
            } else {
                self.waiting.push_back(call);
            }
        }
        sent
    }

    /// The pane and text of each terminal write the window sent.
    fn written(&mut self) -> Vec<(String, String)> {
        let mut writes = Vec::new();
        while let Some(call) = self.poll() {
            if let Some(data) = call["payload"]["args"]["data"].as_str() {
                writes.push((call["payload"]["block_id"].as_str().unwrap().to_owned(), data.to_owned()));
                self.answer(&call, json!({}));
            } else {
                self.waiting.push_back(call);
            }
        }
        writes
    }

    /// Applies one step on the server, types around its reply and announcement, and expects a pause.
    fn change(&mut self, stage: Stage, app: &mut App, call: &Value, after: Value, announce_first: bool) {
        let creates = call["method"] == NEW_WINDOW;
        let result = if creates { json!({"window_id": "new-tab", "block_ids": ["holder"]}) } else { json!({}) };
        self.server = after;
        assert_eq!(self.key(stage, app), creates);
        if announce_first {
            self.announce(stage, app);
            assert!(!self.key(stage, app));
            self.refresh(stage, app);
            let settled = self.painted == "source";
            assert_eq!(self.key(stage, app), creates || settled);
            self.answer(call, result);
            self.note_reply(stage, app, creates);
            assert_eq!(self.key(stage, app), settled);
        } else {
            self.answer(call, result);
            self.note_reply(stage, app, creates);
            assert!(!self.key(stage, app));
            self.announce(stage, app);
            assert!(!self.key(stage, app));
            self.refresh(stage, app);
            assert_eq!(self.key(stage, app), self.painted == "source");
        }
    }

    fn note_reply(&mut self, stage: Stage, app: &mut App, creates: bool) {
        if creates {
            assert!(self.poll().is_none(), "the move must wait until typing is paused");
            self.pump_until(stage, app, |ws| ws.pane_drop_pauses_input());
        }
        self.pump(stage, app);
    }

    /// Lets the worker's request time out, then waits for the window to hear about it.
    fn expire(&mut self, stage: Stage, app: &mut App) {
        self.pump_until(stage, app, |ws| {
            ws.toast.as_ref().is_some_and(|toast| toast.text.contains("Rex did not confirm the final focus"))
        });
    }

    fn finish(mut self, stage: Stage, app: &mut App, steps: &[&str]) {
        let until = Instant::now() + WAIT;
        while !self.key(stage, app) {
            assert!(Instant::now() < until, "typing must work once the drop is over");
            self.pump(stage, app);
        }
        assert_eq!(self.mutations, steps, "each change is sent once");
        self.ctl.close();
    }
}

async fn forward(mut from: mpsc::UnboundedReceiver<Msg>, to: mpsc::UnboundedSender<Msg>) {
    while let Some(msg) = from.recv().await {
        let _ = to.send(msg);
    }
}

fn mirror(ws: &mut Workspace, pane: &str) {
    let terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
    seed_test_terminal_follower(ws, pane);
    install_test_mirror(ws, pane, Pane::for_terminal(terminal).unwrap());
}

fn typing_pauses(name: &str, announce_first: bool) {
    with_test_workspace(module_path!(), name, move |stage, app| {
        let (mut lab, create) = Lab::begin(stage, app, false);
        let mut created = split_off(5, "tab", &["holder"]);
        created["windows"][0] = before()["windows"][0].clone();
        lab.change(stage, app, &create, created, announce_first);
        for (method, after) in [
            (MOVE, split_off(6, "tab", &["holder", "source"])),
            (CLOSE, split_off(7, "tab", &["source"])),
            (FOCUS, split_off(8, "new-tab", &["source"])),
        ] {
            let call = lab.call(method);
            lab.change(stage, app, &call, after, announce_first);
            if method == CLOSE && announce_first {
                lab.read();
            }
        }
        assert_eq!(lab.painted, "source");
        lab.finish(stage, app, &STEPS);
    });
}

#[::core::prelude::v1::test]
fn typing_stays_paused_until_the_new_tab_is_painted_when_replies_come_first() {
    typing_pauses("typing_stays_paused_until_the_new_tab_is_painted_when_replies_come_first", false);
}

#[::core::prelude::v1::test]
fn typing_stays_paused_until_the_new_tab_is_painted_when_announcements_come_first() {
    typing_pauses("typing_stays_paused_until_the_new_tab_is_painted_when_announcements_come_first", true);
}

#[::core::prelude::v1::test]
fn a_refused_move_resumes_typing_in_the_old_tab() {
    with_test_workspace(module_path!(), "a_refused_move_resumes_typing_in_the_old_tab", |stage, app| {
        let (mut lab, call) = Lab::run_to(stage, app, false, MOVE);
        lab.refuse(&call);
        assert!(!lab.key(stage, app));
        let close = lab.call(CLOSE);
        lab.server = before();
        lab.server["revision"] = json!(6);
        lab.answer(&close, json!({}));
        assert!(!lab.key(stage, app));
        lab.refresh(stage, app);
        assert_eq!(lab.painted, "shown");
        lab.finish(stage, app, &STEPS[..3]);
    });
}

#[::core::prelude::v1::test]
fn a_refused_focus_resumes_typing_in_the_old_tab() {
    with_test_workspace(module_path!(), "a_refused_focus_resumes_typing_in_the_old_tab", |stage, app| {
        let (mut lab, call) = Lab::run_to(stage, app, false, FOCUS);
        assert!(!lab.key(stage, app));
        lab.refuse(&call);
        lab.finish(stage, app, &STEPS);
    });
}

#[::core::prelude::v1::test]
fn a_refused_or_unanswered_create_never_pauses_typing() {
    with_test_workspace(module_path!(), "a_refused_or_unanswered_create_never_pauses_typing", |stage, app| {
        for unanswered in [false, true] {
            let (mut lab, call) = Lab::begin(stage, app, unanswered);
            if !unanswered {
                lab.refuse(&call);
            }
            let read = lab.call(VIEW);
            assert!(lab.key(stage, app));
            lab.answer(&read, lab.server.clone());
            lab.finish(stage, app, &STEPS[..1]);
        }
    });
}

#[::core::prelude::v1::test]
fn an_unanswered_move_resumes_typing_after_the_drop_is_checked() {
    let name = "an_unanswered_move_resumes_typing_after_the_drop_is_checked";
    with_test_workspace(module_path!(), name, |stage, app| {
        let (mut lab, _) = Lab::run_to(stage, app, true, MOVE);
        let close = lab.call(CLOSE);
        assert!(!lab.key(stage, app));
        lab.server = split_off(7, "tab", &["source"]);
        lab.answer(&close, json!({}));
        lab.refresh(stage, app);
        assert_eq!(lab.painted, "shown");
        lab.finish(stage, app, &STEPS[..3]);
    });
}

#[::core::prelude::v1::test]
fn an_unanswered_focus_stays_paused_until_a_new_read_shows_the_focus() {
    let name = "an_unanswered_focus_stays_paused_until_a_new_read_shows_the_focus";
    with_test_workspace(module_path!(), name, |stage, app| {
        let (mut lab, _) = Lab::run_to(stage, app, true, FOCUS);
        lab.server = split_off(8, "new-tab", &["source"]);
        lab.expire(stage, app);
        assert!(!lab.key(stage, app), "the view read before the focus request proves nothing");
        lab.refresh(stage, app);
        assert_eq!(lab.painted, "source");
        lab.finish(stage, app, &STEPS);
    });
}

#[::core::prelude::v1::test]
fn a_failed_recovery_read_resumes_typing() {
    with_test_workspace(module_path!(), "a_failed_recovery_read_resumes_typing", |stage, app| {
        let (mut lab, _) = Lab::run_to(stage, app, true, FOCUS);
        lab.expire(stage, app);
        let read = lab.call(VIEW);
        assert!(!lab.key(stage, app));
        lab.refuse(&read);
        lab.pump_until(stage, app, |ws| !ws.pane_drop_pauses_input());
        assert!(lab.key(stage, app));
        lab.server["revision"] = json!(9);
        lab.announce(stage, app);
        lab.refresh(stage, app);
        assert!(lab.key(stage, app), "a later recovery read must not pause typing again");
        lab.finish(stage, app, &STEPS);
    });
}

/// The focus request goes unanswered, its recovery read fails, and no announcement follows.
fn fail_recovery(lab: &mut Lab, stage: Stage, app: &mut App) {
    lab.expire(stage, app);
    let read = lab.call(VIEW);
    assert!(!lab.key(stage, app));
    lab.refuse(&read);
    let typed = Instant::now() + WAIT;
    while !lab.key(stage, app) {
        assert!(Instant::now() < typed, "a drop kept only to protect the layout must not block typing");
        lab.pump(stage, app);
    }
    assert!(stage.read(app).unwrap().shown_pane_drop_pending(), "the layout must still be protected");
}

#[::core::prelude::v1::test]
fn a_failed_new_tab_recovery_resumes_typing_beside_another_window() {
    let name = "a_failed_new_tab_recovery_resumes_typing_beside_another_window";
    with_test_workspace(module_path!(), name, |stage, app| {
        let mut lab = Lab::start(stage, app, true);
        lab.open_window(stage, app);
        let (mut lab, _) = lab.run_drop_to(stage, app, FOCUS);
        fail_recovery(&mut lab, stage, app);
        lab.server["revision"] = json!(9);
        lab.announce(stage, app);
        lab.refresh(stage, app);
        assert!(stage.read(app).unwrap().shown_pane_drop_pending());
        assert!(lab.key(stage, app), "a later recovery read must not block typing again");
        lab.finish(stage, app, &STEPS);
    });
}

#[::core::prelude::v1::test]
fn a_failed_existing_tab_recovery_resumes_typing_beside_another_window() {
    let name = "a_failed_existing_tab_recovery_resumes_typing_beside_another_window";
    with_test_workspace(module_path!(), name, |stage, app| {
        let mut lab = Lab::start(stage, app, true);
        lab.open_window(stage, app);
        Lab::drop_on(stage, app, "source", Target::Tab { window: "peer-tab".into() });
        lab.read();
        lab.pump(stage, app);
        let moved = lab.call(MOVE);
        // A peer changed tabs, so the drop has to put the focus back.
        lab.server = view(
            5,
            "peer-tab",
            &[
                tab("tab", "shown", &["shown", "second"]),
                tab("peer-tab", "peer", &["peer", "source"]),
                tab("own-tab", "own", &["own"]),
            ],
        );
        lab.answer(&moved, json!({}));
        lab.read();
        let focus = lab.call(FOCUS);
        assert_eq!(focus["payload"], json!({"session_id": SESSION, "block_id": "shown"}));
        fail_recovery(&mut lab, stage, app);
        lab.finish(stage, app, &[MOVE, FOCUS]);
    });
}

#[::core::prelude::v1::test]
fn a_drop_pauses_the_main_window_but_not_input_to_another_window() {
    let name = "a_drop_pauses_the_main_window_but_not_input_to_another_window";
    with_test_workspace(module_path!(), name, |stage, app| {
        let mut lab = Lab::start(stage, app, false);
        let own = lab.open_window(stage, app);
        let (mut lab, _) = lab.run_drop_to(stage, app, FOCUS);
        assert!(!lab.key(stage, app));
        for (surface, pane, sent) in [(SurfaceKey::Main, "shown", false), (own, "own", true)] {
            stage
                .update(app, |ws, _, cx| {
                    ws.with_surface(surface, |ws| ws.paste_into(pane, "Alpha".into(), cx)).unwrap();
                })
                .unwrap();
            assert_eq!(lab.written(), Vec::from_iter(sent.then(|| (pane.to_owned(), "Alpha".to_owned()))));
            let press = stage
                .update(app, |ws, _, _| {
                    ws.with_surface(surface, |ws| ws.press_terminal_mouse(pane, b"press".to_vec(), false)).unwrap()
                })
                .unwrap();
            assert_eq!(press.is_some(), sent);
            assert_eq!(lab.written(), Vec::from_iter(sent.then(|| (pane.to_owned(), "press".to_owned()))));
        }
        assert!(!lab.key(stage, app), "the main window is still paused");
        lab.ctl.close();
    });
}

#[::core::prelude::v1::test]
fn a_painted_new_tab_takes_typing_while_the_focus_reply_is_late() {
    let name = "a_painted_new_tab_takes_typing_while_the_focus_reply_is_late";
    with_test_workspace(module_path!(), name, |stage, app| {
        let (mut lab, focus) = Lab::run_to(stage, app, false, FOCUS);
        lab.server = split_off(8, "new-tab", &["source"]);
        lab.announce(stage, app);
        lab.refresh(stage, app);
        assert!(lab.key(stage, app));
        lab.answer(&focus, json!({}));
        lab.read();
        lab.finish(stage, app, &STEPS);
    });
}

#[::core::prelude::v1::test]
fn the_pause_ends_at_its_limit_when_nothing_is_answered() {
    with_test_workspace(module_path!(), "the_pause_ends_at_its_limit_when_nothing_is_answered", |stage, app| {
        let (mut lab, _) = Lab::run_to(stage, app, false, MOVE);
        assert!(!lab.key(stage, app));
        stage.update(app, |ws, _, _| ws.pane_drop_pending.expire_input_pause()).unwrap();
        lab.finish(stage, app, &STEPS[..2]);
    });
}

#[::core::prelude::v1::test]
fn a_disconnect_ends_the_pause_without_resending_the_drop() {
    with_test_workspace(module_path!(), "a_disconnect_ends_the_pause_without_resending_the_drop", |stage, app| {
        let (mut lab, _) = Lab::run_to(stage, app, false, FOCUS);
        lab.server = split_off(8, "new-tab", &["source"]);
        lab.rt.block_on(async {
            lab.peer.close(None).await.unwrap();
            assert!(matches!(bounded(lab.events.recv()).await, Some(control::Event::Lost(_))));
            lab.peer = accept_test_peer(&lab.listener, true).await;
            assert!(matches!(bounded(lab.events.recv()).await, Some(control::Event::Back { .. })));
        });
        stage
            .update(app, |ws, _, _| {
                accept_test_terminal_generation(ws, true);
                assert!(!ws.pane_drop_pauses_input());
                ws.refresh_view();
            })
            .unwrap();
        lab.refresh(stage, app);
        assert_eq!(lab.painted, "source");
        lab.finish(stage, app, &STEPS);
    });
}

#[::core::prelude::v1::test]
fn a_session_switch_ends_the_pause() {
    with_test_workspace(module_path!(), "a_session_switch_ends_the_pause", |stage, app| {
        let (mut lab, call) = Lab::run_to(stage, app, false, MOVE);
        assert!(!lab.key(stage, app));
        stage
            .update(app, |ws, _, cx| {
                assert!(ws.session_input_paused());
                let mut other = before();
                other["session_id"] = json!("other");
                assert!(install_test_switch(ws, "other", other, cx));
                assert!(!ws.session_input_paused());
            })
            .unwrap();
        lab.answer(&call, json!({}));
        lab.ctl.close();
    });
}

#[::core::prelude::v1::test]
fn a_second_drop_that_no_longer_applies_leaves_typing_alone() {
    let name = "a_second_drop_that_no_longer_applies_leaves_typing_alone";
    with_test_workspace(module_path!(), name, |stage, app| {
        let (mut lab, focus) = Lab::run_to(stage, app, false, FOCUS);
        Lab::drop_on(stage, app, "second", Target::NewTab);
        assert!(!lab.key(stage, app));
        lab.change(stage, app, &focus, split_off(8, "new-tab", &["source"]), false);
        assert_eq!(lab.painted, "source");
        lab.finish(stage, app, &STEPS);
    });
}

#[::core::prelude::v1::test]
fn a_peer_focus_change_during_the_drop_does_not_end_the_pause() {
    let name = "a_peer_focus_change_during_the_drop_does_not_end_the_pause";
    with_test_workspace(module_path!(), name, |stage, app| {
        let (mut lab, focus) = Lab::run_to(stage, app, false, FOCUS);
        lab.server = split_off(8, "peer-tab", &["source"]);
        lab.announce(stage, app);
        lab.refresh(stage, app);
        assert_eq!(lab.painted, "peer");
        assert!(!lab.key(stage, app), "the drop is about to focus its own pane");
        lab.change(stage, app, &focus, split_off(9, "new-tab", &["source"]), false);
        assert_eq!(lab.painted, "source");
        lab.finish(stage, app, &STEPS);
    });
}

#[::core::prelude::v1::test]
fn a_peer_focus_change_after_the_drop_keeps_the_view_rex_confirmed() {
    let name = "a_peer_focus_change_after_the_drop_keeps_the_view_rex_confirmed";
    with_test_workspace(module_path!(), name, |stage, app| {
        let (mut lab, focus) = Lab::run_to(stage, app, false, FOCUS);
        lab.server = split_off(9, "peer-tab", &["source"]);
        assert!(!lab.key(stage, app));
        lab.answer(&focus, json!({}));
        lab.refresh(stage, app);
        assert_eq!(lab.painted, "peer");
        lab.finish(stage, app, &STEPS);
    });
}
