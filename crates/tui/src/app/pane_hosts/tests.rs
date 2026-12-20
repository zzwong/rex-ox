use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ghostty_vt::{Terminal, terminal::Options};
use tokio::time::timeout;

use super::*;
use crate::app::{
    data_chunk, install_fixture_stream, open_snapshot,
    test_peer::Peer,
    tests::{BrokenFrame, no_request, recovery_fixture_at, send_call_event},
};

mod paint;

const HOST: &str = "host:fixture";
const WAIT: Duration = Duration::from_secs(5);

fn row(id: &str, host: Value) -> Value {
    json!({"block_id":id, "flavor":"fixture.placeholder", "label":"Shell", "host":host, "owner":"fixture"})
}

fn leaf(id: &str) -> Value {
    json!({"block_id":id})
}

fn split(direction: &str, before: &str, after: &str) -> Value {
    json!({"split":{"direction":direction,"before":leaf(before),"after":leaf(after)}})
}

fn tile(layout: Value, rows: Vec<Value>) -> Value {
    json!({"kind":"tiled", "layout":layout, "blocks":rows})
}

fn float(layout: Value, rows: Vec<Value>, bounds: [f64; 4]) -> Value {
    json!({"kind":"floating", "layout":layout, "blocks":rows, "bounds":bounds})
}

fn view(revision: u64, focus: &str, layers: Vec<Value>) -> Value {
    json!({"session_id":"s", "revision":revision, "active_window_id":"w", "windows":[
        {"window_id":"w", "focused_block_id":focus, "layers":layers}
    ]})
}

fn marked(revision: u64) -> Value {
    view(revision, "remote", vec![tile(leaf("remote"), vec![row("remote", json!(HOST))])])
}

fn screen_row(app: &App, y: u16) -> String {
    let f = app.prev.as_ref().unwrap();
    (0..f.cols).map(|x| f.get(x, y).unwrap().text.as_str()).collect()
}

fn paint(app: &mut App) {
    app.render_to(&mut Vec::new()).unwrap();
}

async fn read(peer: &mut Peer) -> Value {
    let req = timeout(WAIT, peer.next()).await.unwrap();
    assert_eq!(req["method"], "hosts.list");
    assert_eq!(req["payload"], json!({}));
    req
}

async fn answer(peer: &mut Peer, req: &Value, seq: u64, label: Option<&str>) {
    let hosts = label.map(|label| json!({"id":HOST,"label":label})).into_iter().collect::<Vec<_>>();
    peer.send(json!({"type":"response", "id":req["id"], "seq":seq, "payload":{"hosts":hosts}})).await;
}

async fn deliver(
    app: &mut App,
    msgs: &mut mpsc::UnboundedReceiver<AppMsg>,
    evs: &mut mpsc::UnboundedReceiver<control::Event>,
) {
    let msg = timeout(WAIT, msgs.recv()).await.unwrap().unwrap();
    assert!(matches!(msg, AppMsg::PaneHosts(_)));
    assert!(app.deliver_msg(msg, evs).is_none());
}

#[test]
fn pane_host_heading_prioritizes_the_host_and_keeps_whole_graphemes() {
    assert_eq!(fit_heading("Shell", "Lab Beta", 80), "Shell · Lab Beta");
    assert_eq!(fit_heading("", "Lab Beta", 80), "Lab Beta");
    assert_eq!(fit_heading("Shell", "Lab Beta", 10), "Lab Beta");
    assert_eq!(fit_heading("界面", "Be\u{301}ta", 9), "界 · Be\u{301}ta");
    assert_eq!(fit_heading("Very long", "e\u{301}界", 2), "e\u{301}");
    assert_eq!(fit_heading("Shell\n\u{202e}title", "Lab Beta", 80), "Shell  title · Lab Beta");
}

#[tokio::test]
async fn pane_host_reads_start_only_from_admitted_marked_rows() {
    let initial = view(4, "local", vec![tile(leaf("local"), vec![row("local", json!("  "))])]);
    let (mut app, mut msgs, mut peer, _, mut events) = recovery_fixture_at(48, initial.clone()).await;
    assert!(!screen_row(&app, 0).contains("Another host"));
    let notice = send_call_event(&mut peer, &mut events, 10, "hosts_changed", &json!({})).await;
    assert!(app.on_control(notice).is_none());
    app.on_view(1, marked(3));
    no_request(&mut peer).await;

    let mut hidden = initial;
    hidden["revision"] = json!(5);
    hidden["windows"].as_array_mut().unwrap().push(marked(5)["windows"][0].clone());
    hidden["windows"][1]["window_id"] = json!("hidden");
    app.on_view(1, hidden.clone());
    let req = read(&mut peer).await;
    app.on_view(1, hidden);
    no_request(&mut peer).await;
    answer(&mut peer, &req, 11, Some("Lab Beta")).await;
    deliver(&mut app, &mut msgs, &mut events).await;
    let mut next = marked(1);
    next["session_id"] = json!("next");
    app.show_session(1, 12, "next".into(), next);
    paint(&mut app);
    assert!(screen_row(&app, 0).contains("Shell · Lab Beta"));
}

#[tokio::test]
async fn pane_host_drains_dropped_changes_before_painting_a_reply() {
    let (mut app, mut msgs, mut peer, _, mut events) = recovery_fixture_at(48, marked(4)).await;
    assert!(screen_row(&app, 0).contains("Shell · Another host"));
    let req = read(&mut peer).await;
    peer.send(
        json!({"type":"event","seq":12,"payload":{"type":"event_dropped","payload":{"event_type":"hosts_changed"}}}),
    )
    .await;
    answer(&mut peer, &req, 11, Some("Lab Stale")).await;
    deliver(&mut app, &mut msgs, &mut events).await;
    paint(&mut app);
    assert!(screen_row(&app, 0).contains("Shell · Another host"));
    let req = read(&mut peer).await;
    answer(&mut peer, &req, 12, Some("Lab Beta")).await;
    deliver(&mut app, &mut msgs, &mut events).await;
    paint(&mut app);
    assert!(screen_row(&app, 0).contains("Shell · Lab Beta"));
    let notice = send_call_event(&mut peer, &mut events, 13, "hosts_changed", &json!({})).await;
    assert!(app.on_control(notice).is_none());
    let req = read(&mut peer).await;
    peer.send(json!({"type":"response","id":req["id"],"seq":13,"error":{"code":"forbidden","message":"Lab refused"}}))
        .await;
    deliver(&mut app, &mut msgs, &mut events).await;
    paint(&mut app);
    assert!(screen_row(&app, 0).contains("Shell · Another host"));
    no_request(&mut peer).await;
}

#[tokio::test]
async fn pane_host_cache_does_not_cross_a_reconnect_or_a_new_control() {
    timeout(WAIT, async {
        let (mut app, mut msgs, mut peer, listener, mut events) = recovery_fixture_at(48, marked(4)).await;
        let req = read(&mut peer).await;
        answer(&mut peer, &req, 11, Some("Lab Beta")).await;
        deliver(&mut app, &mut msgs, &mut events).await;
        let notice = send_call_event(&mut peer, &mut events, 12, "hosts_changed", &json!({})).await;
        assert!(app.on_control(notice).is_none());
        let req = read(&mut peer).await;
        answer(&mut peer, &req, 12, Some("Lab Stale")).await;
        let stale = msgs.recv().await.unwrap();
        drop(peer);
        let mut peer = Peer::accept(&listener, 48, true).await;
        let lost = events.recv().await.unwrap();
        assert!(matches!(lost, control::Event::Lost(_)));
        assert!(app.on_control(lost).is_none());
        paint(&mut app);
        assert!(screen_row(&app, 0).contains("Shell · Another host"));
        let back = events.recv().await.unwrap();
        assert!(matches!(back, control::Event::Back { connection: 2, resumed: true }));
        assert!(app.on_control(back).is_none());
        let req = peer.next().await;
        assert_eq!(req["method"], "session.view");
        peer.answer(&req, marked(4)).await;
        assert!(app.deliver_msg(msgs.recv().await.unwrap(), &mut events).is_none());
        let req = read(&mut peer).await;
        assert!(app.deliver_msg(stale, &mut events).is_none());
        paint(&mut app);
        assert!(screen_row(&app, 0).contains("Shell · Another host"));
        answer(&mut peer, &req, 13, Some("Lab Gamma")).await;
        deliver(&mut app, &mut msgs, &mut events).await;
        paint(&mut app);
        assert!(screen_row(&app, 0).contains("Shell · Lab Gamma"));

        let (listener, endpoint) = Peer::listen().await;
        let old_endpoint = app.attachment.endpoint();
        let hosts =
            vec![crate::saved_hosts::Host { id: "lab-delta".into(), name: "Lab Delta".into(), address: endpoint }];
        let mut picker = Some(HostPicker::with_fixture_hosts(hosts, app.retired.clone()));
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let active = picker.as_mut().unwrap();
        active.mark_painted(true);
        assert!(matches!(active.key(enter, old_endpoint), Step::Stay));
        let (reply, mut peer) = tokio::join!(HostPicker::next(&mut picker), async {
            let mut peer = Peer::accept(&listener, 48, false).await;
            let req = peer.next().await;
            assert_eq!(req["method"], "session.bootstrap");
            peer.answer(&req, json!({"attach_all":{"sessions":[{"session_id":"s", "label":"Lab"}]}})).await;
            peer
        });
        let active = picker.as_mut().unwrap();
        assert!(active.complete(reply).is_none());
        active.mark_painted(true);
        assert!(matches!(active.key(enter, old_endpoint), Step::Stay));
        let (reply, ()) = tokio::join!(HostPicker::next(&mut picker), async {
            for method in ["session.attach", "session.view"] {
                let req = peer.next().await;
                assert_eq!(req["method"], method);
                peer.answer(&req, json!({"view":marked(4)})).await;
            }
        });
        let destination = picker.as_mut().unwrap().complete(reply).unwrap();
        let (next, mut inbox, mut next_events) = app.switch_host(destination);
        app = next;
        paint(&mut app);
        assert!(screen_row(&app, 0).contains("Shell · Another host"));
        let req = read(&mut peer).await;
        answer(&mut peer, &req, 13, Some("Lab Delta")).await;
        deliver(&mut app, &mut inbox.messages, &mut next_events).await;
        paint(&mut app);
        assert!(screen_row(&app, 0).contains("Shell · Lab Delta"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn pane_host_headings_follow_zoom_float_layers_and_tiny_grids() {
    let remote = row("remote", json!(HOST));
    let local = row("local", Value::Null);
    let mut far = row("far", json!(HOST));
    far["availability"] = json!({"state":"unavailable", "reason":"plugin_crashed", "message":"Lab plugin stopped"});
    let mut setup = view(
        4,
        "local",
        vec![
            tile(split("vertical", "local", "remote"), vec![local.clone(), remote.clone()]),
            float(leaf("one"), vec![row("one", json!(HOST))], [0.3, 0.25, 0.5, 0.5]),
            float(split("horizontal", "near", "far"), vec![row("near", Value::Null), far], [0.45, 0.35, 0.55, 0.6]),
        ],
    );
    let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture_at(48, setup.clone()).await;
    let top = app.placement.layers[2].frame.as_ref().unwrap().rect.y;
    let far = app.placement.content_rect("far").unwrap();
    let one = app.placement.content_rect("one").unwrap();
    let remote = app.placement.content_rect("remote").unwrap();
    assert!(screen_row(&app, top).contains('╭'));
    assert!(!screen_row(&app, top).contains("Another host"));
    assert!(screen_row(&app, top + 1).contains("Shell · Another host"));
    assert!(screen_row(&app, one.y - 1).contains("Shell · Another host"));
    assert!(screen_row(&app, remote.y - 1).contains("Shell · Another host"));
    assert_eq!(far.y, top + 2);
    assert_eq!(app.placement.pane_heading_at(far.x, far.y - 1), Some("far"));
    assert_eq!(app.placement.content_at(far.x, far.y - 1), None);
    assert_eq!(app.placement.content_at(far.x, far.y), Some(("far", far)));
    assert_eq!(app.placement.content_at(one.x, one.y), Some(("one", one)));
    assert_eq!(app.placement.pane_heading_at(one.x, remote.y - 1), None);
    assert_eq!(app.placement.content_at(one.x, remote.y - 1), Some(("one", one)));
    assert_eq!(app.placement.content_rect("near").unwrap().y, top + 1);
    assert_eq!(app.placement.content_rect("local").unwrap().y, 0);

    setup["revision"] = json!(5);
    setup["windows"][0]["zoomed_block_id"] = json!("far");
    setup["windows"][0]["focused_block_id"] = json!("far");
    app.on_view(1, setup.clone());
    let mut failed = BrokenFrame { fail_on_flush: true };
    assert!(app.render_to(&mut failed).is_err());
    assert_eq!(app.placement.content_rect("one"), Some(one));
    paint(&mut app);
    assert_eq!(app.placement.layers.len(), 1);
    assert_eq!(app.placement.content_rect("far").unwrap().y, 1);
    assert!(screen_row(&app, 0).contains("Shell · Another host"));
    assert!((1..23).any(|y| screen_row(&app, y).contains("Pane unavailable")));
    app.size.1 = 1;
    paint(&mut app);
    assert_eq!(app.placement.content_rect("far").unwrap().h, 1);
    assert!(!screen_row(&app, 0).contains("Another host"));

    setup["revision"] = json!(6);
    setup["windows"][0]["zoomed_block_id"] = Value::Null;
    setup["windows"][0]["layers"] = json!([float(
        split("horizontal", "far", "near"),
        vec![row("far", json!(HOST)), row("near", Value::Null)],
        [0.0, 0.0, 1.0, 1.0]
    )]);
    app.size = (4, 8);
    app.on_view(1, setup);
    paint(&mut app);
    assert_eq!(app.placement.panes().count(), 1);
    assert_eq!(app.placement.content_rect("far").unwrap().y, 2);
    assert_eq!(app.placement.pane_heading_at(1, 1), Some("far"));
    assert_eq!(app.placement.pane_heading_at(1, 0), None);
}

#[tokio::test]
async fn pane_host_rename_preserves_grids_dividers_input_and_copy_coordinates() {
    timeout(WAIT, async {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 48, false));
        let (ctl, mut events) = connected.unwrap();
        let (data_tx, _data) = stream::bounded_channel();
        let (msg_tx, mut msgs) = mpsc::unbounded_channel();
        let terminal_row = |id, host| {
            let mut r = row(id, host);
            r["flavor"] = json!(session::SHELL_FLAVOR);
            r
        };
        let initial = view(
            4,
            "remote",
            vec![tile(
                split("horizontal", "local", "remote"),
                vec![terminal_row("local", Value::Null), terminal_row("remote", json!(HOST))],
            )],
        );
        let mut app = App::new(endpoint, ctl, "s".into(), (1, initial), (81, 7), data_tx, msg_tx);
        for (block, rows) in [("local", 6), ("remote", 5)] {
            let t = Terminal::new(Options { cols: 40, rows, ..Options::default() }).unwrap();
            let generation = install_fixture_stream(&mut app, block);
            open_snapshot(&mut app, generation, block, &t);
            data_chunk(&mut app, generation, block, b"first cell\r\nsecond\r\nlast\x1b[H\x1b[?1002h\x1b[?1006h");
        }
        paint(&mut app);
        let mut sizes = HashMap::new();
        for _ in 0..3 {
            let req = peer.next().await;
            if req["method"] == "hosts.list" {
                answer(&mut peer, &req, 11, Some("Lab Beta")).await;
            } else {
                assert_eq!(req["method"], "block.method");
                assert_eq!(req["payload"]["method"], "resize");
                sizes.insert(req["payload"]["block_id"].as_str().unwrap().to_owned(), req["payload"]["args"].clone());
                peer.answer(&req, json!({})).await;
            }
        }
        assert_eq!(
            sizes,
            HashMap::from([
                ("local".into(), json!({"columns":40,"rows":6})),
                ("remote".into(), json!({"columns":40,"rows":5}))
            ])
        );
        deliver(&mut app, &mut msgs, &mut events).await;
        paint(&mut app);
        let content = app.placement.content_rect("remote").unwrap();
        assert_eq!((content.x, content.y, content.h), (41, 1, 5));
        assert!(screen_row(&app, 0).contains("Shell · Lab Beta"));
        assert!(screen_row(&app, 1).contains("first cell"));
        let cursor = app.prev.as_ref().unwrap().cursor.unwrap();
        assert_eq!((cursor.x, cursor.y), (41, 1));
        let mouse = |app: &mut App, kind, row| {
            app.on_input(Received {
                workspace: app.display.workspace(),
                target: app.display.target(),
                input: Input::Event(Event::Mouse(MouseEvent { kind, column: 41, row, modifiers: KeyModifiers::NONE })),
            })
        };
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 0);
        no_request(&mut peer).await;
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 1);
        let req = peer.next().await;
        assert_eq!(req["payload"]["block_id"], "remote");
        assert_eq!(req["payload"]["args"]["data"], "\x1b[<0;1;1M");
        peer.answer(&req, json!({})).await;
        mouse(&mut app, MouseEventKind::Down(MouseButton::Right), 0);
        no_request(&mut peer).await;
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 0);
        let req = peer.next().await;
        assert_eq!(req["payload"]["block_id"], "remote");
        assert_eq!(req["payload"]["args"]["data"], "\x1b[<0;1;1m");
        peer.answer(&req, json!({})).await;

        let layout_epoch = app.display.epoch();
        let target = app.display.target();
        let outer: Vec<_> = app.placement.panes().cloned().collect();
        let divider = app.placement.border_at(40, 0).unwrap().clone();
        for (seq, name, text) in [(12, Some("Lab Gamma"), "Lab Gamma"), (13, None, "Another host")] {
            let notice = send_call_event(&mut peer, &mut events, seq, "hosts_changed", &json!({})).await;
            assert!(app.on_control(notice).is_none());
            let req = read(&mut peer).await;
            answer(&mut peer, &req, seq, name).await;
            deliver(&mut app, &mut msgs, &mut events).await;
            paint(&mut app);
            assert!(screen_row(&app, 0).contains(text));
            assert_eq!(app.display.epoch(), layout_epoch);
            assert_eq!(app.display.target(), target);
            assert_eq!(app.attachment.revision(), 4);
            assert_eq!(app.placement.panes().cloned().collect::<Vec<_>>(), outer);
            assert_eq!(app.placement.border_at(40, 0), Some(&divider));
            no_request(&mut peer).await;
        }

        let left = MouseButton::Left;
        for (kind, column, row) in [(MouseEventKind::Down(left), 41, 1), (MouseEventKind::Drag(left), 45, 1)] {
            app.on_mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::SHIFT });
        }
        assert_eq!(app.terminals.pane("remote").unwrap().selection_text().as_deref(), Some("first"));
        app.drag = None;
        app.enter_copy_mode();
        app.copy_mode.as_mut().unwrap().mode.search_for("first", false, app.terminals.pane("remote").unwrap());
        paint(&mut app);
        assert!(screen_row(&app, 0).contains("Another host"));
        assert!(screen_row(&app, 1).contains("first cell"));
        let frame = app.prev.as_ref().unwrap();
        assert!(frame.cursor.is_none());
        assert_eq!(frame.get(41, 1).unwrap().bg, Color::Magenta);
        assert_eq!(frame.get(42, 1).unwrap().bg, Color::Cyan);
        app.leave_copy_mode();

        data_chunk(&mut app, 2, "remote", b"\r\n".repeat(20));
        app.scroll_page("remote", true);
        assert_eq!(app.terminals.pane("remote").unwrap().scrolled().unwrap().0, 4);
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}
