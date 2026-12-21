use std::time::{Duration, Instant};

use gpui_kit::{App, Window};
use rex_core::{control::Event, server::canonical_address};
use serde_json::json;
use tokio::{runtime::Runtime, sync::mpsc, time::timeout};

use super::*;
use crate::workspace::{
    Attachments, Control,
    creation_tests::{answer, request},
    presenter_window::PresenterWindow,
    presenters::Scope,
    tests::{
        TestPeer, connect_test_peer, focused_pane_view, install_test_terminal_control, reconnect_test_peer,
        with_test_workspace_at,
    },
};

const HOST: &str = "host:fixture";
const WAIT: Duration = Duration::from_secs(4);
const QUIET: Duration = Duration::from_millis(120);
const SHELL: &str = "com.superlogical.terminal.shell";
const HOME: &str = "unix:///fixture/home.sock";

struct Peer {
    wire: TestPeer,
    events: mpsc::UnboundedReceiver<Event>,
}

struct Lab {
    rt: Runtime,
    peer: Peer,
    listener: tokio::net::TcpListener,
    ctl: Control,
    replies: mpsc::UnboundedReceiver<Msg>,
}

impl Lab {
    fn connect(ws: &mut Workspace) -> Self {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let (ctl, events, wire) = rt.block_on(connect_test_peer(&listener));
        let (tx, replies) = mpsc::unbounded_channel();
        ws.msg_tx = tx;
        ws.local_server = "unix:///fixture/local.sock".into();
        ws.home_sync.home_endpoint = Some(HOME.into());
        install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
        ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), ws.shown_id().to_owned()));
        ws.reset_pane_hosts(Some(ctl.connection()));
        Self { rt, peer: Peer { wire, events }, listener, ctl, replies }
    }

    fn next_read(&mut self, wait: Duration) -> Option<Value> {
        self.rt.block_on(async {
            timeout(wait, async {
                loop {
                    let rpc = request(&mut self.peer.wire).await;
                    if rpc["method"] == "hosts.list" {
                        return rpc;
                    }
                }
            })
            .await
            .ok()
        })
    }

    fn read(&mut self) -> Value {
        self.next_read(WAIT).expect("pane host read")
    }

    fn quiet(&mut self) {
        assert!(self.next_read(QUIET).is_none(), "unexpected pane host read");
    }

    fn reply(&mut self, read: &Value, response: Value) -> Msg {
        self.rt.block_on(answer(&mut self.peer.wire, read, response));
        self.result()
    }

    fn result(&mut self) -> Msg {
        self.rt.block_on(async {
            timeout(WAIT, async {
                loop {
                    let msg = self.replies.recv().await.unwrap();
                    if matches!(msg, Msg::PaneHosts(_)) {
                        return msg;
                    }
                }
            })
            .await
            .expect("pane host result")
        })
    }

    fn event(&mut self) -> Event {
        self.rt.block_on(async { timeout(WAIT, self.peer.events.recv()).await }).unwrap().unwrap()
    }
}

fn run(name: &str, f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>, &mut Lab) + 'static) {
    with_test_workspace_at(module_path!(), name, "unix:///fixture/workspace.sock", move |handle, app| {
        handle
            .update(app, |ws, window, cx| {
                let mut lab = Lab::connect(ws);
                f(ws, window, cx, &mut lab);
                lab.ctl.close();
            })
            .unwrap();
    });
}

fn view(rev: u64, host: Value) -> Value {
    let mut view = focused_pane_view(SHELL);
    view["revision"] = json!(rev);
    let row = &mut view["windows"][0]["layers"][0]["blocks"][0];
    row["label"] = json!("Shell");
    row["host"] = host;
    row["host_id"] = json!(HOST);
    row["owner"] = json!(HOST);
    view
}

fn record(seq: u64, name: &str) -> Value {
    json!({"seq":seq,"payload":{"hosts":[{"id":HOST,"label":name},{"id":"other","host_id":HOST,"label":"Wrong ID"}]}})
}

fn notice(connection: u64, seq: u64, changed: Value) -> Event {
    Event::Server { connection, seq, event: changed, received_at: Instant::now() }
}

fn changed() -> Value {
    json!({"type":"hosts_changed","payload":{"hash":"fixture"}})
}

#[test]
fn pane_host_demand_follows_admission_and_list_gaps() {
    run("pane_host_demand_follows_admission_and_list_gaps", |ws, window, cx, lab| {
        use crate::settings::RemoteHost;
        let home_key = canonical_address(HOME);
        ws.settings.remote_hosts = vec![RemoteHost {
            id: HOST.into(),
            name: "Home list label".into(),
            address: "unix:///fixture/other.sock".into(),
            icon: Default::default(),
            paused: false,
            home_key: Some(home_key.clone()),
            allow_script_questions: false,
            script_questions_identity: None,
        }];
        let home = rex_core::hosts::parse_host_list_response(&json!({"hash":"home", "hosts":[{
            "id":HOST,"label":"Home list label","endpoints":["unix:///fixture/other.sock"]
        }]}))
        .unwrap();
        ws.home_sync.apply_fresh_list(HOME, &home_key, false, &home, &ws.settings.remote_hosts);

        let connection = ws.accepted_epoch();
        assert!(ws.apply_view(view(3, json!("   "))));
        assert!(!ws.apply_view(view(2, json!(HOST))));
        ws.on_event(notice(connection, 5, changed()), window, cx);
        assert_eq!(ws.pane_title("b1"), "Shell");
        lab.quiet();

        assert!(ws.apply_view(view(4, json!(HOST))));
        assert_eq!(ws.pane_title("b1"), "Shell · Another host");
        let read = lab.read();
        assert!(ws.apply_view(view(5, json!(HOST))));
        ws.on_msg(lab.reply(&read, json!({"seq":6,"error":{"code":"forbidden","message":"fixture"}})), cx);
        assert_eq!(ws.pane_title("b1"), "Shell · Another host");
        lab.quiet();

        ws.on_event(notice(connection, 7, changed()), window, cx);
        let read = lab.read();
        ws.on_event(
            notice(connection, 9, json!({"type":"event_dropped","payload":{"event_type":"hosts_changed"}})),
            window,
            cx,
        );
        ws.on_msg(lab.reply(&read, record(8, "Outdated")), cx);
        assert_eq!(ws.pane_title("b1"), "Shell · Another host");
        let repair = lab.read();
        ws.on_msg(lab.reply(&repair, record(9, "Lab Beta")), cx);
        assert_eq!(ws.pane_title("b1"), "Shell · Lab Beta");
        lab.quiet();

        ws.on_event(notice(connection, 10, changed()), window, cx);
        let read = lab.read();
        ws.on_msg(lab.reply(&read, json!({"seq":10,"payload":{"hosts":[]}})), cx);
        assert_eq!(ws.pane_title("b1"), "Shell · Another host");
        assert!(ws.apply_view(view(6, Value::Null)));
        assert_eq!(ws.pane_title("b1"), "Shell");
        lab.quiet();
    });
}

#[test]
fn tab_card_reads_only_its_tabs_rows_and_resolves_on_the_session_server() {
    use crate::tab_card::Source;

    run("tab_card_reads_only_its_tabs_rows_and_resolves_on_the_session_server", |ws, _, cx, lab| {
        let mut shown = view(2, Value::Null);
        shown["windows"][0]["focused_block_id"] = json!("cached-remote");
        assert!(ws.apply_view(shown));
        let live = Source::Live { window: "w1".into() };
        let cached = Source::Session { session: "other".into(), window: "w2".into() };
        let passive =
            Source::Host { host: "/fixture/passive.sock".into(), session: "other".into(), window: "w2".into() };
        let cached_view = |revision, host: Value| {
            json!({"revision": revision, "windows": [
                {"window_id":"w2", "focused_block_id":"cached-remote", "layers":[{"blocks":[
                    {"block_id":"cached-local","flavor":SHELL}, {"block_id":"cached-remote","host":host,"flavor":SHELL}
                ]}]}
            ]})
        };
        super::super::host_sidebar::tests::seed_test_observed_view(
            ws,
            "/fixture/passive.sock",
            "other",
            &cached_view(3, json!(HOST)),
        );
        assert_eq!(ws.tab_panes(&passive).iter().map(|pane| pane.host).collect::<Vec<_>>(), [Some(ANOTHER_HOST), None]);
        lab.quiet();

        let epoch = ws.sidebar_state.epoch();
        ws.finish_sidebar_session_view(epoch, "other".into(), false, Ok(cached_view(2, Value::Null)));
        lab.quiet();
        ws.finish_sidebar_session_view(epoch + 1, "other".into(), false, Ok(cached_view(4, json!(HOST))));
        ws.finish_sidebar_session_view(epoch, "other".into(), false, Ok(cached_view(1, json!(HOST))));
        lab.quiet();

        ws.finish_sidebar_session_view(epoch, "other".into(), false, Ok(cached_view(3, json!(HOST))));
        ws.activity.load_front(
            "other",
            "cached-remote",
            &json!({
                "child":{"pid":10,"name":"sh","cwd":"/fixture/home/work"},
                "foreground":{"pid":20,"name":"make","cwd":"/fixture/home/work"},
                "home":"/fixture/home"
            }),
            1,
        );
        let theme = crate::theme::Theme::kiln();
        let line_text = |ws: &Workspace| {
            ws.tab_panes(&cached)
                .iter()
                .map(|pane| {
                    let line = pane.line(ws, &theme);
                    (line.title().full().into_owned(), line.detail)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(line_text(ws), [("make · Another host".into(), Some("~/work".into())), ("Terminal".into(), None)]);
        let read = lab.read();
        ws.on_msg(lab.reply(&read, record(4, "Lab Beta")), cx);
        assert_eq!(line_text(ws)[0], ("make · Lab Beta".into(), Some("~/work".into())));
        assert_eq!(ws.tab_panes(&passive)[0].host, Some(ANOTHER_HOST));
        let shown = ws.tab_panes(&live);
        assert!(!shown[0].in_tab);
        assert!(shown.iter().all(|pane| pane.host.is_none()));

        let token =
            ws.tab_reorder.submit("other".into(), crate::chrome::tab_drag::Move { tab: "w2".into(), before: None });
        ws.finish_tab_order_view(false, "other".into(), token, Some(cached_view(4, Value::Null)));
        assert_eq!(ws.tab_panes(&cached)[0].host, Some("Lab Beta"));
        ws.finish_tab_order_view(true, "other".into(), token, Some(cached_view(4, Value::Null)));
        assert_eq!(line_text(ws)[0], ("make".into(), Some("~/work".into())));
        ws.on_pane_hosts_changed(ws.accepted_epoch(), 5, &changed(), cx);
        lab.quiet();
        let token =
            ws.tab_reorder.submit("other".into(), crate::chrome::tab_drag::Move { tab: "w2".into(), before: None });
        ws.finish_tab_order_view(true, "other".into(), token, Some(cached_view(5, json!(HOST))));
        let read = lab.read();
        ws.on_msg(lab.reply(&read, record(5, "Lab Gamma")), cx);
        assert_eq!(line_text(ws)[0], ("make · Lab Gamma".into(), Some("~/work".into())));
        lab.quiet();
    });
}

#[test]
fn pane_host_scope_rejects_old_sockets_and_equal_epochs_on_replacement_controls() {
    run("pane_host_scope_rejects_old_sockets_and_equal_epochs_on_replacement_controls", |ws, window, cx, lab| {
        let first = ws.accepted_epoch();
        assert!(ws.apply_view(view(2, json!(HOST))));
        let read = lab.read();
        ws.on_msg(lab.reply(&read, record(3, "Lab Beta")), cx);
        assert_eq!(ws.pane_title("b1"), "Shell · Lab Beta");
        let (replacement, _, peer) = lab.rt.block_on(crate::workspace::tests::test_control_peer());
        assert_eq!(first, replacement.connection());

        ws.on_event(notice(first, 4, changed()), window, cx);
        let read = lab.read();
        let from_first_control = lab.reply(&read, record(5, "Old control"));
        crate::workspace::tests::bootstrap_test_control(ws, replacement.clone(), first);
        ws.reset_pane_hosts(Some(first));
        ws.on_msg(from_first_control, cx);
        ws.observe_cached_pane_hosts(true);
        assert!(ws.pane_host_resolver().is_none());
        assert_eq!(ws.pane_title("b1"), "Shell · Another host");
        assert!(ws.apply_view(view(3, json!(HOST))));
        let mut peer = peer;
        let read = lab.rt.block_on(async { timeout(WAIT, request(&mut peer)).await }).unwrap();
        assert_eq!(read["method"], "hosts.list");
        lab.rt.block_on(answer(&mut peer, &read, record(7, "Replacement")));
        ws.on_msg(lab.result(), cx);
        assert_eq!(ws.pane_title("b1"), "Shell · Replacement");
        replacement.close();

        crate::workspace::tests::bootstrap_test_control(ws, lab.ctl.clone(), first);
        ws.reset_pane_hosts(Some(first));
        assert!(ws.apply_view(view(4, json!(HOST))));
        let read = lab.read();
        let from_first_socket = lab.reply(&read, record(6, "Old socket"));
        let new_peer = lab.rt.block_on(async {
            lab.peer.wire.close(None).await.unwrap();
            reconnect_test_peer(&lab.listener, &lab.ctl, true).await
        });
        lab.peer.wire = new_peer;
        let lost = lab.event();
        assert!(matches!(lost, Event::Lost(_)));
        ws.on_event(lost, window, cx);
        assert_eq!(ws.pane_title("b1"), "Shell · Another host");
        let back = lab.event();
        assert!(matches!(back, Event::Back { resumed: true, .. }));
        ws.on_event(back, window, cx);
        let epoch = ws.accepted_epoch();
        assert_ne!(epoch, first);
        ws.on_msg(from_first_socket, cx);
        assert_eq!(ws.pane_title("b1"), "Shell · Another host");
        lab.quiet();

        assert!(ws.apply_view(view(5, json!(HOST))));
        let read = lab.read();
        ws.on_msg(lab.reply(&read, record(8, "Lab Gamma")), cx);
        ws.on_event(notice(first, 100, changed()), window, cx);
        assert_eq!(ws.pane_title("b1"), "Shell · Lab Gamma");
        lab.quiet();
    });
}

#[test]
fn pane_host_reply_waits_for_a_queued_dropped_notice() {
    run("pane_host_reply_waits_for_a_queued_dropped_notice", |ws, window, cx, lab| {
        let mut snapshot = view(2, Value::Null);
        snapshot["windows"][0]["layers"].as_array_mut().unwrap().push(json!({
            "layer_id":"float", "kind":"floating", "bounds":[0.1,0.1,0.4,0.4],
            "layout":{"block_id":"remote"},
            "blocks":[{"block_id":"remote","label":"Shell","flavor":SHELL,"host":HOST}]
        }));
        let scope = Scope::Layer { tab: "w1".into(), layer: "float".into() };
        assert!(ws.apply_view(snapshot));
        let handle = ws.open_test_presenter_scope(scope, cx).downcast::<PresenterWindow>().unwrap();
        handle.update(cx, |presenter, _, _| presenter.title_updates = Some(Vec::new())).unwrap();
        let (send, events) = mpsc::unbounded_channel();
        ws.pump_events(events, cx);
        let read = lab.read();
        send.send(notice(
            ws.accepted_epoch(),
            12,
            json!({
                "type":"event_dropped", "payload":{"event_type":"hosts_changed"}
            }),
        ))
        .unwrap();
        let result = lab.reply(&read, record(11, "Lab Stale"));
        ws.on_window_msg(result, window, cx);
        assert_eq!(handle.update(cx, |_, window, _| window.window_title()).unwrap(), "Shell · Another host");
        let repair = lab.read();
        ws.on_window_msg(lab.reply(&repair, record(12, "Lab Beta")), window, cx);
        assert_eq!(handle.update(cx, |_, window, _| window.window_title()).unwrap(), "Shell · Lab Beta");
        assert_eq!(
            handle.read(cx).unwrap().title_updates.as_deref().unwrap(),
            ["Shell · Another host", "Shell · Lab Beta"]
        );
    });
}

#[test]
fn pane_window_titles_refresh_without_a_view_install_or_terminal_output() {
    run("pane_window_titles_refresh_without_a_view_install_or_terminal_output", |ws, window, cx, lab| {
        let mut snapshot = view(2, Value::Null);
        let tab = &mut snapshot["windows"][0];
        tab["layers"].as_array_mut().unwrap().push(json!({
            "layer_id":"float", "kind":"floating", "bounds":[0.1,0.1,0.4,0.4],
            "layout":{"split":{"before":{"block_id":"remote"},"after":{"block_id":"local"}}},
            "blocks":[{"block_id":"remote","label":"Build","flavor":SHELL,"host":HOST},
                      {"block_id":"local","label":"Tests","flavor":SHELL}]
        }));
        let scope = Scope::Layer { tab: tab["window_id"].as_str().unwrap().into(), layer: "float".into() };
        assert!(ws.apply_view(snapshot));
        let handle = ws.open_test_presenter_scope(scope, cx).downcast::<PresenterWindow>().unwrap();
        let title = |cx: &mut App| handle.update(cx, |_, window, _| window.window_title()).unwrap();
        let read = lab.read();
        ws.on_msg(lab.reply(&read, record(3, "Lab Beta")), cx);
        assert_eq!(title(cx), "Build · Lab Beta");
        let connection = ws.accepted_epoch();
        ws.on_event(notice(connection, 4, changed()), window, cx);
        assert_eq!(title(cx), "Build · Another host");
        let read = lab.read();
        ws.on_msg(lab.reply(&read, record(4, "Lab Gamma")), cx);
        assert_eq!(title(cx), "Build · Lab Gamma");
        assert_eq!(ws.view_floor(), 2);
        ws.on_event(Event::Lost("fixture transport loss".into()), window, cx);
        assert_eq!(title(cx), "Build · Another host — Reconnecting…");
    });
}
