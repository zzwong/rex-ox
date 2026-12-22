use super::*;
use crate::{
    settings::Settings,
    workspace::{
        SurfaceKey,
        creation_tests::drive_until,
        pane_layout::tests::{park, retire, second_stage},
        presenters::Scope,
        remote_control::State,
        tests::{
            TestPeer, focused_pane_view, hold_test_root, install_test_mirror, test_control_peer,
            test_workspace_root_at, with_test_clipboard_workspace_configured_at,
        },
    },
};
use futures::{SinkExt, StreamExt};
use gpui_kit::{InputEvent, MouseButton, MouseDownEvent, MouseUpEvent, TestApp, WindowHandle, point, px};
use rex_core::control::Event;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{io::AsyncWriteExt as _, runtime::Runtime, sync::mpsc, time::timeout};
use tokio_tungstenite::tungstenite::Message;

const LOCAL: &str = "/lab/local.sock";
const GRANTED: &str = "ssh://build.invalid/lab/rex.sock";
const UNGRANTED: &str = "ssh://review.invalid/lab/rex.sock";
const UNSAVED: &str = "ssh://scratch.invalid/lab/rex.sock";
const LOOPBACK: &str = "http://localhost:54321/check";
const WEB: &str = "https://example.invalid/link";
const DIAL: &str = "block:fixture-dial";

pub(crate) fn show_link_prompt(window: &mut Window, cx: &mut App) {
    let _ = Consent { question: "Open this link?", detail: WEB.into(), yes: "Open Link" }.show(window, cx);
}

fn profile(path: &Path) -> Settings {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        json!({
            "remote_control": true, "remote_control_grants_version": 1,
            "remote_hosts": [
                {"id": "build", "name": "Build Lab", "address": GRANTED},
                {"id": "review", "name": "Review Lab", "address": UNGRANTED},
            ],
        })
        .to_string(),
    )
    .unwrap();
    let settings = Settings::load_from_path_checked(path).unwrap();
    let host = settings.remote_control_source(LOCAL, GRANTED).unwrap();
    Settings::set_remote_control_grant(path, &host, true).unwrap()
}

fn attach(ws: &mut Workspace, ctl: Control, settings: &Settings, address: &str) {
    ws.local_server = LOCAL.into();
    ws.settings = settings.clone();
    ws.remote_control = State::new(settings, LOCAL, address);
    crate::workspace::tests::bootstrap_test_display(ws, "fixture", ctl.connection());
    ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), ws.shown_id().to_owned()));
    let connection = ctl.connection();
    crate::workspace::tests::bootstrap_test_control(ws, ctl, connection);
    crate::workspace::tests::mark_test_attached(ws);
    let mut snapshot = focused_pane_view("com.superlogical.terminal.shell");
    snapshot["windows"][0]["layers"][0]["blocks"][0]["creator_name"] = json!("com.superlogical.terminal");
    crate::workspace::tests::show_test_snapshot(ws, snapshot);
    crate::workspace::tests::seed_test_terminal_follower(ws, "b1");
}

fn request(ws: &mut Workspace, cx: &mut Context<Workspace>, url: &str, timeout_ms: u64) {
    let principal = json!({"kind": "peer", "transport": "unix", "uid": 1001});
    ws.perform_requested(ws.accepted_epoch(), &open_payload(url, timeout_ms, principal), cx);
}

fn open_payload(url: &str, timeout_ms: u64, principal: Value) -> Value {
    json!({
        "call_id": "open-fixture", "action": open_request::ACTION, "origin": "cli", "args": {"url": url},
        "session_id": "fixture", "block_id": "b1", "timeout_ms": timeout_ms,
        "requester": {"info": {"kind": "cli", "name": "rex"}, "principal": principal},
    })
}

pub(crate) struct Fixture<'a> {
    pub(crate) window: WindowHandle<Workspace>,
    pub(crate) app: &'a mut TestApp,
    rt: Runtime,
    peer: TestPeer,
    events: mpsc::UnboundedReceiver<Event>,
    path: PathBuf,
    settings: Settings,
    display_traffic: bool,
}

fn fixture(name: &str, address: &str, run: impl FnOnce(&mut Fixture<'_>)) {
    fixture_with_revision(module_path!(), name, address, "30", run);
}

pub(crate) fn fixture_with_revision(
    module: &str,
    name: &str,
    address: &str,
    revision: &str,
    run: impl FnOnce(&mut Fixture<'_>),
) {
    with_test_clipboard_workspace_configured_at(
        module,
        name,
        address,
        |child, home| {
            child.env(links::OPEN_LOG_ENV, home.join("open.log")).env("REX_OX_API_REVISION", revision);
        },
        |window, app| {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            let path = Settings::settings_path().unwrap();
            let settings = profile(&path);
            let (ctl, events, peer) = rt.block_on(test_control_peer());
            app.update(|cx| {
                window
                    .update(cx, |ws, _, _| {
                        ws.rt = rt.handle().clone();
                        attach(ws, ctl, &settings, address);
                    })
                    .unwrap();
            });
            run(&mut Fixture { window, app, rt, peer, events, path, settings, display_traffic: false });
        },
    );
}

impl Fixture<'_> {
    pub(crate) fn update<R>(&mut self, f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R) -> R {
        self.app.update(|cx| self.window.update(cx, f).unwrap())
    }

    fn open(&mut self, url: &str) {
        self.update(|ws, _, cx| request(ws, cx, url, 10_000));
        self.app.run_until_parked();
    }

    fn install_terminal_link(ws: &mut Workspace, url: &str) {
        let mut terminal =
            ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 40, rows: 4, max_scrollback: 0 }).unwrap();
        terminal.vt_write(format!("\x1b]8;;{url}\x1b\\open link\x1b]8;;\x1b\\").as_bytes());
        install_test_mirror(ws, "b1", rex_core::pane::Pane::for_terminal(terminal).unwrap());
    }

    fn click_terminal(&mut self, url: &str) {
        self.update(|ws, window, cx| {
            Self::install_terminal_link(ws, url);
            ws.surface.opened_link = None;
            ws.chip = None;
            let at = rex_core::pane::PanePoint { x: 2, y: 0, at_top: true };
            assert!(ws.activate_terminal_link("b1", at, None, point(px(0.), px(0.)), window, cx));
        });
        self.app.run_until_parked();
        assert!(!self.prompted());
        self.update(|ws, _, _| assert!(ws.pending_terminal_link.is_none()));
    }

    fn click_presenter(&mut self) -> SurfaceKey {
        self.update(|ws, _, _| {
            let mut snapshot = ws.snapshot().raw().clone();
            let layer = &mut snapshot["windows"][0]["layers"][0];
            layer["kind"] = json!("tiled");
            layer["layout"] = json!({"block_id": "b1"});
            crate::workspace::tests::show_test_snapshot(ws, snapshot);
            Self::install_terminal_link(ws, LOOPBACK);
        });
        let key = self.app.update(|cx| {
            let ws = self.window.update(cx, |_, _, cx| cx.entity()).unwrap();
            let window = second_stage(&ws, cx);
            let key = park(window, Scope::Tab("w1".into()), cx);
            window
                .update(cx, |_, window, cx| {
                    ws.update(cx, |ws, cx| {
                        ws.with_surface(key, |ws| {
                            let at = rex_core::pane::PanePoint { x: 2, y: 0, at_top: true };
                            assert!(ws.activate_terminal_link("b1", at, None, point(px(0.), px(0.)), window, cx));
                        })
                        .unwrap();
                    });
                })
                .unwrap();
            key
        });
        self.app.run_until_parked();
        key
    }

    fn prompt_free_failure(&mut self, expected: &str, handoffs: usize, forwards: usize) {
        let window = self.window;
        let text = drive_until(self.app, &self.rt, |app| {
            app.update(|cx| {
                window.read(cx).unwrap().toast.as_ref().map(|toast| {
                    assert!(toast.danger);
                    toast.text.to_string()
                })
            })
        });
        assert!(text.contains(expected), "{text}");
        self.update(|ws, _, _| {
            assert!(ws.chip.is_none());
            assert!(ws.surface.opened_link.is_none());
            ws.toast = None;
        });
        self.quiet(handoffs, forwards);
    }

    fn fill_manual_slots(&mut self, count: usize) {
        let expected = self.update(|ws, _, _| ws.forwards.len()) + count;
        for n in 0..count {
            self.update(|ws, _, cx| ws.start_forward("127.0.0.1".into(), 54000 + n as u16, cx));
            let list = self.receive("block_creator.list");
            self.discover(&list);
            let new = self.receive("session.new_block");
            self.answer(&new, json!({"block_id": format!("block:manual-{n}")}));
        }
        let window = self.window;
        drive_until(self.app, &self.rt, |app| {
            app.update(|cx| (window.read(cx).unwrap().forwards.len() == expected).then_some(()))
        });
        self.update(|ws, _, _| ws.toast = None);
    }

    fn prompted(&mut self) -> bool {
        self.update(|_, window, _| window.has_active_prompt())
    }

    fn click_link_choice(&mut self, approve: bool) {
        self.click_choice(approve, 0);
    }

    /// `extra_lines` counts detail lines beyond a loopback link's two.
    fn click_choice(&mut self, approve: bool, extra_lines: usize) {
        self.app.update(|cx| {
            cx.update_window(self.window.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                let size = window.viewport_size();
                // A loopback authority and sending host occupy two detail
                // lines; each further line moves the centered buttons down
                // by half a line.
                let offset = if approve { 47. } else { 22. } + 10. * extra_lines as f32;
                let position = point(size.width / 2., size.height / 2. + px(offset));
                let button = MouseButton::Left;
                window.dispatch_event(
                    MouseDownEvent { button, position, click_count: 1, ..Default::default() }.to_platform_input(),
                    cx,
                );
                window.dispatch_event(
                    MouseUpEvent { button, position, click_count: 1, ..Default::default() }.to_platform_input(),
                    cx,
                );
            })
            .unwrap();
        });
        self.app.run_until_parked();
        assert!(!self.prompted(), "the choice should dismiss the prompt");
    }

    pub(crate) fn allow_terminal_display_traffic(&mut self) {
        self.display_traffic = true;
    }

    fn next(&mut self, wait: Duration) -> Option<Value> {
        let end = Instant::now() + wait;
        while Instant::now() < end {
            self.app.run_until_parked();
            if let Ok(msg) = self.rt.block_on(async { timeout(Duration::from_millis(5), self.peer.next()).await }) {
                match msg.unwrap().unwrap() {
                    Message::Text(text) => {
                        let rpc: Value = serde_json::from_str(&text).unwrap();
                        let display_only = match rpc["method"].as_str() {
                            Some("session.own_block") => rpc["payload"]["mode"] == "take",
                            Some("block.method") => matches!(
                                rpc["payload"]["method"].as_str(),
                                Some("resize" | "program_status" | "process" | "title" | "set_theme")
                            ),
                            Some("session.view") => true,
                            Some("data.connect") => rpc["payload"]["data_ref_id"] == "terminal",
                            _ => false,
                        };
                        if self.display_traffic && display_only {
                            self.answer(&rpc, Value::Null);
                        } else {
                            return Some(rpc);
                        }
                    }
                    Message::Ping(_) | Message::Pong(_) => (),
                    frame => panic!("unexpected peer frame: {frame:?}"),
                }
            }
        }
        None
    }

    fn receive(&mut self, method: &str) -> Value {
        let rpc = self.next(Duration::from_secs(3)).unwrap_or_else(|| panic!("expected {method}"));
        assert_eq!(rpc["method"], method, "{rpc}");
        rpc
    }

    pub(crate) fn answer(&mut self, rpc: &Value, payload: Value) {
        let response = json!({"type": "response", "id": rpc["id"], "seq": 2, "payload": payload});
        self.rt.block_on(self.peer.send(Message::text(response.to_string()))).unwrap();
    }

    /// Answers `rpc` with a refusal.
    fn refuse(&mut self, rpc: &Value) {
        let response = json!({"type": "response", "id": rpc["id"], "seq": 2,
            "error": {"code": "forbidden", "message": "fixture refusal"}});
        self.rt.block_on(self.peer.send(Message::text(response.to_string()))).unwrap();
    }

    pub(crate) fn quiet(&mut self, handoffs: usize, forwards: usize) {
        assert_eq!(self.next(Duration::from_millis(60)), None, "no more calls expected");
        assert_eq!(self.opened().lines().count(), handoffs);
        self.update(|ws, _, _| assert_eq!(ws.forwards.len(), forwards));
    }

    fn opened(&self) -> String {
        std::fs::read_to_string(std::env::var_os(links::OPEN_LOG_ENV).unwrap()).unwrap_or_default()
    }

    fn wait_for_open(&mut self) -> Url {
        self.wait_for_handoff(0)
    }

    pub(crate) fn wait_for_handoff(&mut self, index: usize) -> Url {
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            self.app.run_until_parked();
            if let Some(url) = self.opened().lines().nth(index) {
                return Url::parse(url).unwrap();
            }
            assert!(Instant::now() < end, "expected a desktop handoff");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn reply(&mut self, success: bool) -> Value {
        let rpc = self.receive("client.reply");
        assert_eq!(rpc["payload"]["call_id"], "open-fixture");
        if success {
            assert_eq!(rpc["payload"], json!({"call_id": "open-fixture", "result": null}));
        } else {
            assert_eq!(rpc["payload"]["error"]["code"], "refused");
        }
        rpc
    }

    fn discover(&mut self, list: &Value) {
        self.answer(list, json!({"creators": [{"flavors": [{"flavor": tunnel::DIAL}]}]}));
    }

    pub(crate) fn dial(&mut self) -> Value {
        self.dial_port(54321)
    }

    fn dial_port(&mut self, port: u16) -> Value {
        let list = self.receive("block_creator.list");
        self.discover(&list);
        let new = self.receive("session.new_block");
        assert_eq!(new["payload"]["flavor"], tunnel::DIAL);
        assert_eq!(new["payload"]["options"]["host"], "localhost");
        assert_eq!(new["payload"]["options"]["port"], port);
        new
    }

    fn close_dial(&mut self) {
        let close = self.receive("block.close");
        assert_eq!(close["payload"], json!({"block_id": DIAL, "session_id": "fixture"}));
        self.answer(&close, Value::Null);
    }

    fn set_grant(&self, allowed: bool) {
        let host = self.settings.remote_control_source(LOCAL, GRANTED).unwrap();
        Settings::set_remote_control_grant(&self.path, &host, allowed).unwrap();
    }

    fn lose_socket(&mut self) {
        let lost = self.rt.block_on(async {
            self.peer.get_mut().shutdown().await.unwrap();
            timeout(Duration::from_secs(3), self.events.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(lost, Event::Lost(_)));
        self.update(|ws, window, cx| ws.on_event(lost, window, cx));
    }

    fn expire(&mut self) {
        self.app.advance_clock(Duration::from_secs(11));
        self.app.run_until_parked();
        assert!(!self.prompted());
        let reply = self.reply(false);
        self.answer(&reply, Value::Null);
        self.quiet(0, 0);
    }
}

#[::core::prelude::v1::test]
fn terminal_clicks_forward_without_cli_permission_and_reuse_by_destination() {
    fixture_with_revision(
        module_path!(),
        "terminal_clicks_forward_without_cli_permission_and_reuse_by_destination",
        UNGRANTED,
        "24",
        |f| {
            f.update(|ws, _, _| assert_eq!(ws.current_control_revision(), Some(24)));
            f.click_terminal(LOOPBACK);
            let new = f.dial();
            f.update(|ws, _, _| assert!(ws.chip.is_none() && ws.surface.opened_link.is_none()));
            f.quiet(0, 0);
            f.answer(&new, json!({"block_id": DIAL}));
            let first = f.wait_for_open();
            assert!(first.host_str().unwrap().starts_with("rex-"));
            assert!(first.host_str().unwrap().ends_with(".localhost"));
            assert_eq!(first.path(), "/check");
            f.update(|ws, _, _| {
                assert_eq!(ws.chip.as_ref().unwrap().text.as_ref(), "Opening localhost:54321");
            });
            f.quiet(1, 1);

            f.click_terminal("https://localhost:54321/again?fixture=1#part");
            let next = f.wait_for_handoff(1);
            assert_eq!((next.host(), next.port()), (first.host(), first.port()));
            assert_eq!(
                (next.scheme(), next.path(), next.query(), next.fragment()),
                ("https", "/again", Some("fixture=1"), Some("part"))
            );
            f.quiet(2, 1);
        },
    );
}

#[::core::prelude::v1::test]
fn a_presenter_opens_a_forwarded_link_without_flashing_main() {
    fixture("a_presenter_opens_a_forwarded_link_without_flashing_main", UNGRANTED, |f| {
        f.allow_terminal_display_traffic();
        f.click_presenter();
        let new = f.dial();
        f.answer(&new, json!({"block_id": DIAL}));
        let url = f.wait_for_open();
        assert!(url.host_str().unwrap().ends_with(".localhost"));
        assert_eq!(url.path(), "/check");
        f.update(|ws, _, _| assert!(ws.surface.opened_link.is_none() && ws.chip.is_none()));
        f.quiet(1, 1);
    });
}

#[::core::prelude::v1::test]
fn a_forward_created_during_presenter_retirement_is_closed_without_handoff() {
    fixture("a_forward_created_during_presenter_retirement_is_closed_without_handoff", UNGRANTED, |f| {
        f.allow_terminal_display_traffic();
        let key = f.click_presenter();
        let new = f.dial();
        let ws = f.update(|_, _, cx| cx.entity());
        f.app.update(|cx| retire(&ws, key, cx));
        f.answer(&new, json!({"block_id": DIAL}));
        f.close_dial();
        f.quiet(0, 0);
    });
}

#[::core::prelude::v1::test]
fn terminal_clicks_leave_local_loopback_urls_unchanged() {
    fixture("terminal_clicks_leave_local_loopback_urls_unchanged", "unix:///lab/other.sock", |f| {
        f.click_terminal(LOOPBACK);
        assert_eq!(f.wait_for_open().as_str(), LOOPBACK);
        f.quiet(1, 0);
    });
}

#[::core::prelude::v1::test]
fn terminal_clicks_leave_public_urls_unchanged_on_a_remote_host() {
    fixture("terminal_clicks_leave_public_urls_unchanged_on_a_remote_host", UNGRANTED, |f| {
        f.click_terminal(WEB);
        assert_eq!(f.wait_for_open().as_str(), WEB);
        f.quiet(1, 0);
    });
}

#[::core::prelude::v1::test]
fn terminal_clicks_consume_unsupported_invalid_or_unavailable_remote_links() {
    fixture("terminal_clicks_consume_unsupported_invalid_or_unavailable_remote_links", UNGRANTED, |f| {
        f.click_terminal(LOOPBACK);
        let list = f.receive("block_creator.list");
        f.answer(&list, json!({"creators": []}));
        f.prompt_free_failure("can't forward ports", 0, 0);

        for (url, reason) in [("http://localhost:0/", "Port 0"), ("http://user@localhost/", "credentials")] {
            f.click_terminal(url);
            f.prompt_free_failure(reason, 0, 0);
        }
        for paused in [true, false] {
            f.update(|ws, _, _| hold_test_root(ws, paused, "Review Lab"));
            f.click_terminal(LOOPBACK);
            f.prompt_free_failure("not connected", 0, 0);
        }
    });
}

#[::core::prelude::v1::test]
fn terminal_clicks_leave_all_manual_slots_alone() {
    fixture("terminal_clicks_leave_all_manual_slots_alone", UNGRANTED, |f| {
        f.fill_manual_slots(16);
        f.click_terminal(LOOPBACK);
        f.prompt_free_failure("Stop a port forward", 0, 16);
        f.update(|ws, _, _| assert!(ws.forwards.iter().all(|f| f.open.is_none())));
    });
}

#[::core::prelude::v1::test]
fn a_failed_terminal_replacement_leaves_the_old_forward_usable() {
    fixture("a_failed_terminal_replacement_leaves_the_old_forward_usable", UNGRANTED, |f| {
        f.click_terminal(LOOPBACK);
        let new = f.dial();
        f.answer(&new, json!({"block_id": DIAL}));
        let original = f.wait_for_open();
        f.fill_manual_slots(15);
        f.click_terminal("http://localhost:54322/replacement");
        let new = f.dial_port(54322);
        let response = json!({"type":"response", "id":new["id"], "seq":2, "error":{"code":"forbidden", "message":"fixture refusal"}});
        f.rt.block_on(f.peer.send(Message::text(response.to_string()))).unwrap();
        f.prompt_free_failure("fixture refusal", 1, 16);
        f.click_terminal(LOOPBACK);
        assert_eq!(f.wait_for_handoff(1), original);
        f.quiet(2, 16);
        f.rt.block_on(tokio::net::TcpStream::connect(("127.0.0.1", original.port().unwrap()))).unwrap();
        let stream = f.receive("data.connect");
        assert_eq!(stream["payload"]["block_id"], DIAL);
        f.answer(&stream, Value::Null);
    });
}

#[::core::prelude::v1::test]
fn a_terminal_forward_created_during_a_host_switch_is_closed_without_handoff() {
    fixture("a_terminal_forward_created_during_a_host_switch_is_closed_without_handoff", UNGRANTED, |f| {
        f.click_terminal(LOOPBACK);
        let new = f.dial();
        let (retired, _keep_control_live) = f.update(|ws, window, cx| {
            // Keep the original socket open independently of its retired root to observe cleanup there.
            let control = ws.installed_control().unwrap().clone();
            window.replace_root(cx, |window, cx| test_workspace_root_at(&ws.rt, GRANTED, window, cx));
            (cx.weak_entity(), control)
        });
        f.app.run_until_parked();
        assert!(retired.upgrade().is_none());
        f.answer(&new, json!({"block_id": DIAL}));
        f.close_dial();
        f.quiet(0, 0);
        f.update(|ws, _, _| assert_eq!(ws.endpoint(), GRANTED));
    });
}

#[::core::prelude::v1::test]
fn a_timed_out_terminal_forward_checks_inventory_without_retrying_the_create() {
    fixture("a_timed_out_terminal_forward_checks_inventory_without_retrying_the_create", UNGRANTED, |f| {
        f.update(|ws, _, _| {
            let ctl = ws.installed_control().unwrap().clone().with_short_reply_deadline();
            let connection = ctl.connection();
            crate::workspace::tests::bootstrap_test_control(ws, ctl, connection);
            crate::workspace::tests::mark_test_attached(ws);
        });
        f.click_terminal(LOOPBACK);
        f.dial();
        let inventory = f.receive("session.list_blocks");
        f.answer(&inventory, json!({"blocks": [{"block_id": DIAL}]}));
        f.prompt_free_failure("Rex didn't confirm the link", 0, 0);
    });
}

#[::core::prelude::v1::test]
fn a_lost_terminal_forward_create_is_not_retried_or_handed_off() {
    fixture("a_lost_terminal_forward_create_is_not_retried_or_handed_off", UNGRANTED, |f| {
        f.click_terminal(LOOPBACK);
        f.dial();
        f.lose_socket();
        let window = f.window;
        drive_until(f.app, &f.rt, |app| app.update(|cx| window.read(cx).unwrap().toast.is_some().then_some(())));
        f.update(|ws, _, _| {
            assert!(ws.forwards.is_empty() && ws.chip.is_none() && ws.surface.opened_link.is_none());
            let toast = ws.toast.as_ref().unwrap();
            assert!(toast.danger && toast.wrap);
            assert_eq!(toast.text.as_ref(), "Rex didn't confirm the link, so it didn't open. You can try again.");
        });
        assert!(f.opened().is_empty());
    });
}

#[::core::prelude::v1::test]
fn a_paired_device_is_refused_even_with_a_remote_control_grant() {
    fixture("a_paired_device_is_refused_even_with_a_remote_control_grant", GRANTED, |f| {
        let principal = json!({"kind": "paired_device", "transport": "pairing", "uid": 1001});
        f.update(|ws, _, cx| {
            ws.perform_requested(ws.accepted_epoch(), &open_payload(LOOPBACK, 10_000, principal), cx);
        });
        assert!(!f.prompted());
        let reply = f.reply(false);
        f.answer(&reply, Value::Null);
        f.quiet(0, 0);
    });
}

#[::core::prelude::v1::test]
fn a_different_saved_host_cannot_open_a_loopback_link_silently() {
    fixture("a_different_saved_host_cannot_open_a_loopback_link_silently", UNGRANTED, |f| {
        f.open(LOOPBACK);
        assert!(f.prompted(), "the Review Lab must ask first");
        f.quiet(0, 0);
        f.click_link_choice(false);
        let reply = f.reply(false);
        f.answer(&reply, Value::Null);
        f.quiet(0, 0);
    });
}

#[::core::prelude::v1::test]
fn the_granted_host_opens_a_web_link_after_reply_but_still_asks_for_a_file() {
    fixture("the_granted_host_opens_a_web_link_after_reply_but_still_asks_for_a_file", GRANTED, |f| {
        f.open("file:///srv/fixture/notes.txt");
        assert!(f.prompted());
        f.quiet(0, 0);
        f.expire();

        f.open(WEB);
        assert!(!f.prompted());
        let reply = f.reply(true);
        f.quiet(0, 0);
        f.answer(&reply, Value::Null);
        assert_eq!(f.wait_for_open().as_str(), WEB);
        f.quiet(1, 0);
    });
}

#[::core::prelude::v1::test]
fn approval_can_forward_a_link_from_an_unsaved_host() {
    fixture("approval_can_forward_a_link_from_an_unsaved_host", UNSAVED, |f| {
        f.open(LOOPBACK);
        assert!(f.prompted());
        f.quiet(0, 0);
        f.click_link_choice(true);
        let new = f.dial();
        f.answer(&new, json!({"block_id": DIAL}));
        let reply = f.reply(true);
        assert!(f.opened().is_empty());
        f.answer(&reply, Value::Null);
        let url = f.wait_for_open();
        assert!(url.host_str().unwrap().ends_with(".localhost"));
        assert_eq!(url.path(), "/check");
        f.quiet(1, 1);
    });
}

#[::core::prelude::v1::test]
fn rex_open_notices_a_lost_dial_block_reply_after_approval() {
    fixture("rex_open_notices_a_lost_dial_block_reply_after_approval", UNGRANTED, |f| {
        f.open(LOOPBACK);
        assert!(f.prompted());
        f.quiet(0, 0);
        f.click_link_choice(true);
        f.dial();
        f.lose_socket();
        drive_until(f.app, &f.rt, |app| app.update(|cx| f.window.read(cx).unwrap().toast.is_some().then_some(())));
        f.update(|ws, _, _| {
            assert!(ws.forwards.is_empty());
            let toast = ws.toast.as_ref().unwrap();
            assert!(toast.danger && toast.wrap);
            assert_eq!(toast.text.as_ref(), "Rex didn't confirm the link, so it didn't open. You can try again.");
        });
        assert!(f.opened().is_empty());
    });
}

#[::core::prelude::v1::test]
fn a_readded_host_or_unreadable_profile_cannot_use_a_stale_grant() {
    fixture("a_readded_host_or_unreadable_profile_cannot_use_a_stale_grant", GRANTED, |f| {
        let original = std::fs::read(&f.path).unwrap();
        Settings::update_remote_hosts(&f.path, |hosts| {
            hosts.retain(|host| host.address != GRANTED);
            Ok(())
        })
        .unwrap();
        let settings = Settings::update_remote_hosts(&f.path, |hosts| {
            hosts.push(f.settings.remote_hosts[0].clone());
            Ok(())
        })
        .unwrap();
        let new = settings.remote_control_source(LOCAL, GRANTED).unwrap();
        assert_ne!(Some(&new), f.settings.remote_control_source(LOCAL, GRANTED).as_ref());
        // Even renewing permission on the replacement row must not grant the old attachment.
        Settings::set_remote_control_grant(&f.path, &new, true).unwrap();
        f.open(LOOPBACK);
        assert!(f.prompted());
        f.quiet(0, 0);
        f.expire();

        std::fs::write(&f.path, &original).unwrap();
        std::fs::rename(&f.path, f.path.with_extension("saved")).unwrap();
        std::fs::create_dir(&f.path).unwrap();
        assert!(Settings::load_from_path_checked(&f.path).is_err());
        f.open(LOOPBACK);
        assert!(f.prompted());
        f.quiet(0, 0);
        f.expire();
    });
}

#[::core::prelude::v1::test]
fn revocation_during_discovery_prevents_creation_and_during_creation_closes_the_dial() {
    fixture("revocation_during_discovery_prevents_creation_and_during_creation_closes_the_dial", GRANTED, |f| {
        f.open(LOOPBACK);
        let discovery = f.receive("block_creator.list");
        f.set_grant(false);
        f.discover(&discovery);
        let reply = f.reply(false);
        f.answer(&reply, Value::Null);
        f.quiet(0, 0);

        f.set_grant(true);
        f.open(LOOPBACK);
        let new = f.dial();
        f.set_grant(false);
        f.answer(&new, json!({"block_id": DIAL}));
        let reply = f.reply(false);
        f.close_dial();
        f.answer(&reply, Value::Null);
        f.quiet(0, 0);
    });
}

#[::core::prelude::v1::test]
fn revocation_during_reply_closes_only_the_provisional_dial() {
    fixture("revocation_during_reply_closes_only_the_provisional_dial", GRANTED, |f| {
        f.open(LOOPBACK);
        let new = f.dial();
        f.answer(&new, json!({"block_id": DIAL}));
        let reply = f.reply(true);
        f.quiet(0, 1);
        f.set_grant(false);
        f.answer(&reply, Value::Null);
        f.close_dial();
        f.quiet(0, 0);

        f.set_grant(true);
        f.open(LOOPBACK);
        let new = f.dial();
        f.answer(&new, json!({"block_id": DIAL}));
        let reply = f.reply(true);
        f.answer(&reply, Value::Null);
        f.wait_for_open();
        f.quiet(1, 1);

        f.open(LOOPBACK);
        let reuse = f.reply(true);
        f.quiet(1, 1);
        f.set_grant(false);
        f.answer(&reuse, Value::Null);
        f.quiet(1, 1);
    });
}

const SIGN_IN: &str = "https://example.invalid/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A{port}%2Fcallback";
/// The sign-in prompt's link takes two lines and the port three.
const SIGN_IN_LINES: usize = 3;
const DIAL_2: &str = "block:fixture-dial-2";

const BASE: u32 = 20_000;

/// The forward under test binds the port itself, so the fixture can't hold it
/// open. A port from `bind(0)` can be handed straight to a parallel test before
/// the forward binds it; ports below the kernel's ephemeral range never are.
/// The port must also be free on `::1`, which sign-in forwards can claim too.
fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    const SPAN: u32 = 10_000;
    let start = std::process::id().wrapping_add(NEXT.fetch_add(1, Ordering::Relaxed) * 97);
    (0..SPAN)
        .map(|i| (BASE + start.wrapping_add(i) % SPAN) as u16)
        .find(|&port| {
            std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
                && std::net::TcpListener::bind(("::1", port))
                    .map_or_else(|e| e.kind() != std::io::ErrorKind::AddrInUse, |_| true)
        })
        .expect("a free loopback port below the ephemeral range")
}

impl Fixture<'_> {
    fn open_sign_in(&mut self, port: u16) -> String {
        self.open_sign_in_with(
            port,
            json!({"port": port, "host": "localhost", "address": "127.0.0.1", "pid": 4242}),
            1001,
        )
    }

    fn open_sign_in_with(&mut self, port: u16, forward: Value, uid: u32) -> String {
        self.open_sign_in_via("localhost", port, forward, uid)
    }

    /// Opens a sign-in link whose redirect names `redirect_host`.
    fn open_sign_in_via(&mut self, redirect_host: &str, port: u16, forward: Value, uid: u32) -> String {
        let url = SIGN_IN.replace("localhost", redirect_host).replace("{port}", &port.to_string());
        let principal = json!({"kind": "peer", "transport": "unix", "uid": uid});
        let mut payload = open_payload(&url, 10_000, principal);
        payload["args"]["forward"] = forward;
        self.update(|ws, _, cx| ws.perform_requested(ws.accepted_epoch(), &payload, cx));
        url
    }

    fn approve_sign_in(&mut self) {
        assert!(self.prompted(), "a sign-in forward always asks");
        let (opened, forwards) = (self.opened().lines().count(), self.update(|ws, _, _| ws.forwards.len()));
        self.quiet(opened, forwards);
        self.click_choice(true, SIGN_IN_LINES);
    }

    fn start_sign_in(&mut self, port: u16, host: &str, block: &str) {
        let list = self.receive("block_creator.list");
        self.discover(&list);
        let new = self.receive("session.new_block");
        assert_eq!(
            new["payload"]["options"],
            json!({"host": host, "port": port, "client_address": format!("127.0.0.1:{port}")})
        );
        self.answer(&new, json!({"block_id": block}));
        let reply = self.reply(true);
        self.answer(&reply, Value::Null);
    }
}

#[::core::prelude::v1::test]
fn a_granted_host_still_asks_and_a_reuse_restarts_the_sign_in_limit() {
    fixture("a_granted_host_still_asks_and_a_reuse_restarts_the_sign_in_limit", GRANTED, |f| {
        let port = free_port();
        let url = f.open_sign_in(port);
        f.approve_sign_in();
        f.start_sign_in(port, "127.0.0.1", DIAL);
        assert_eq!(f.wait_for_open().as_str(), url, "the link opens unchanged");
        f.quiet(1, 1);
        f.update(|ws, _, _| {
            let running = ws.running_forwards();
            assert_eq!(running.len(), 1, "Forward Port lists the sign-in forward so it can be stopped");
            assert_eq!(running[0].local, format!("127.0.0.1:{port}"));
        });

        // Another request for the same port and program reuses the forward
        // and gets a full time limit of its own.
        f.app.advance_clock(Duration::from_secs(9 * 60));
        f.open_sign_in(port);
        f.approve_sign_in();
        let reply = f.reply(true);
        f.answer(&reply, Value::Null);
        assert_eq!(f.wait_for_handoff(1).as_str(), url);
        f.quiet(2, 1);
        // Past the first request's limit, the forward is still listed.
        f.app.advance_clock(Duration::from_secs(2 * 60));
        f.quiet(2, 1);

        f.app.advance_clock(Duration::from_secs(8 * 60));
        f.close_dial();
        f.quiet(2, 0);
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err(), "the port is free again");
    });
}

#[::core::prelude::v1::test]
fn a_sign_in_to_a_program_listening_elsewhere_replaces_the_forward() {
    fixture("a_sign_in_to_a_program_listening_elsewhere_replaces_the_forward", UNGRANTED, |f| {
        let port = free_port();
        f.open_sign_in(port);
        f.approve_sign_in();
        f.start_sign_in(port, "127.0.0.1", DIAL);
        f.wait_for_open();
        f.quiet(1, 1);

        f.open_sign_in_with(port, json!({"port": port, "host": "localhost", "address": "::1"}), 1001);
        f.approve_sign_in();
        f.close_dial();
        f.start_sign_in(port, "::1", DIAL_2);
        f.wait_for_handoff(1);
        f.quiet(2, 1);
        f.update(|ws, _, _| assert_eq!(ws.forwards[0].tunnel.block, DIAL_2));
    });
}

#[::core::prelude::v1::test]
fn a_busy_sign_in_port_shows_an_error_and_opens_nothing() {
    fixture("a_busy_sign_in_port_shows_an_error_and_opens_nothing", GRANTED, |f| {
        let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = busy.local_addr().unwrap().port();
        f.open_sign_in(port);
        f.approve_sign_in();
        let list = f.receive("block_creator.list");
        f.discover(&list);
        let reply = f.reply(false);
        let message = format!("Port {port} is in use on this computer.");
        assert_eq!(reply["payload"]["error"]["message"], message);
        f.answer(&reply, Value::Null);
        f.prompt_free_failure(&format!("Couldn't open the sign-in link: {message}"), 0, 0);
    });
}

#[::core::prelude::v1::test]
fn a_sign_in_link_asks_first_and_refuses_privileged_ports_and_other_targets() {
    fixture("a_sign_in_link_asks_first_and_refuses_privileged_ports_and_other_targets", UNGRANTED, |f| {
        f.open_sign_in(free_port());
        assert!(f.prompted());
        f.quiet(0, 0);
        f.expire();

        for (port, forward, message) in [
            (
                631,
                json!({"port": 631, "host": "localhost", "address": "127.0.0.1"}),
                "Port 631 is below 1024 and can't be forwarded.",
            ),
            (
                48642,
                json!({"port": 48642, "host": "localhost", "address": "192.0.2.10"}),
                "The sign-in forward must reach a loopback address on the host.",
            ),
        ] {
            f.open_sign_in_with(port, forward, 1001);
            assert!(!f.prompted());
            let reply = f.reply(false);
            assert_eq!(reply["payload"]["error"]["message"], message);
            f.answer(&reply, Value::Null);
            f.quiet(0, 0);
        }
    });
}

#[::core::prelude::v1::test]
fn without_a_listener_or_a_matching_redirect_a_sign_in_link_opens_as_before() {
    fixture("without_a_listener_or_a_matching_redirect_a_sign_in_link_opens_as_before", GRANTED, |f| {
        let port = free_port();
        for (n, forward) in [
            json!({"port": port, "host": "localhost"}),
            json!({"port": port + 1, "host": "localhost", "address": "127.0.0.1"}),
        ]
        .into_iter()
        .enumerate()
        {
            let url = f.open_sign_in_with(port, forward, 1001);
            assert!(!f.prompted(), "an allowed host opens an ordinary link without asking");
            let reply = f.reply(true);
            f.answer(&reply, Value::Null);
            assert_eq!(f.wait_for_handoff(n).as_str(), url);
            f.quiet(n + 1, 0);
        }
    });
}

#[::core::prelude::v1::test]
fn another_local_socket_opens_a_sign_in_link_without_a_forward() {
    fixture("another_local_socket_opens_a_sign_in_link_without_a_forward", "/lab/alternate.sock", |f| {
        let port = free_port();
        let uid = rustix::process::getuid().as_raw();
        let url = f.open_sign_in_with(port, json!({"port": port, "host": "localhost", "address": "127.0.0.1"}), uid);
        // The ordinary prompt, as for any link from a socket that isn't
        // this computer's own server.
        f.click_link_choice(true);
        let reply = f.reply(true);
        f.answer(&reply, Value::Null);
        assert_eq!(f.wait_for_open().as_str(), url);
        f.quiet(1, 0);
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err(), "nothing listens on the port");
    });
}

/// Answers the data stream of one forwarded connection: reads the request
/// and sends back `response`.
async fn serve_data(data: &tokio::net::TcpListener, response: &'static [u8]) -> Vec<u8> {
    let (mut ws, request) = data_request(data).await;
    ws.send(Message::binary(response.to_vec())).await.unwrap();
    ws.send(Message::Close(None)).await.unwrap();
    request
}

type DataStream = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

/// Accepts the data stream of one forwarded connection and reads its request.
async fn data_request(data: &tokio::net::TcpListener) -> (DataStream, Vec<u8>) {
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
    let (stream, _) = data.accept().await.unwrap();
    #[allow(clippy::result_large_err)]
    let select_bytes = |_: &Request, mut reply: Response| {
        reply.headers_mut().insert("Sec-WebSocket-Protocol", rex_core::data::BYTES_SUBPROTOCOL.parse().unwrap());
        Ok(reply)
    };
    let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_bytes).await.unwrap();
    let hello = ws.next().await.unwrap().unwrap();
    assert_eq!(hello.into_data()[0], 0x01);
    let mut welcome = vec![0; 32];
    welcome[0] = 0x81;
    ws.send(Message::binary(welcome)).await.unwrap();
    let request = match ws.next().await.unwrap().unwrap() {
        Message::Binary(bytes) => bytes.to_vec(),
        other => panic!("expected the request, got {other:?}"),
    };
    (ws, request)
}

/// Sends `request` through the forward on `port` and reads the whole reply.
async fn browse(port: u16, request: &'static [u8]) -> Vec<u8> {
    use tokio::io::AsyncReadExt as _;
    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    tcp.write_all(request).await.unwrap();
    let mut page = Vec::new();
    tcp.read_to_end(&mut page).await.unwrap();
    page
}

impl Fixture<'_> {
    /// Carries one callback through the sign-in forward on `port`.
    fn callback(&mut self, data: &std::sync::Arc<tokio::net::TcpListener>, port: u16) {
        let data = data.clone();
        let server = self.rt.spawn(async move { serve_data(&data, b"HTTP/1.0 200 OK\r\n\r\nsigned in").await });
        let browser = self.rt.spawn(browse(port, b"GET /callback?code=fixture HTTP/1.0\r\n\r\n"));
        let connect = self.receive("data.connect");
        assert_eq!(connect["payload"]["block_id"], DIAL);
        self.answer(&connect, json!({"ticket": "AAAAAAAAAAAAAAAAAAAAAA"}));
        assert_eq!(self.rt.block_on(browser).unwrap(), b"HTTP/1.0 200 OK\r\n\r\nsigned in");
        assert_eq!(self.rt.block_on(server).unwrap(), b"GET /callback?code=fixture HTTP/1.0\r\n\r\n");
    }

    fn data_listener(&self, data: std::net::TcpListener) -> std::sync::Arc<tokio::net::TcpListener> {
        let _runtime = self.rt.enter();
        std::sync::Arc::new(tokio::net::TcpListener::from_std(data).unwrap())
    }
}

#[::core::prelude::v1::test]
fn a_sign_in_forward_closes_itself_after_the_callback() {
    let data = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    data.set_nonblocking(true).unwrap();
    let address = format!("http://{}", data.local_addr().unwrap());
    fixture("a_sign_in_forward_closes_itself_after_the_callback", &address, move |f| {
        let port = free_port();
        let url = f.open_sign_in(port);
        f.approve_sign_in();
        f.start_sign_in(port, "127.0.0.1", DIAL);
        assert_eq!(f.wait_for_open().as_str(), url);
        f.quiet(1, 1);

        let data = f.data_listener(data);
        f.callback(&data, port);

        // The forward closes on its own once its grace period has passed;
        // `rex_core::tunnel`'s tests check the grace period itself.
        let close = f.next(SIGN_IN_GRACE + Duration::from_secs(3)).expect("the forward closed");
        assert_eq!(close["method"], "block.close");
        assert_eq!(close["payload"], json!({"block_id": DIAL, "session_id": "fixture"}));
        f.answer(&close, Value::Null);
        f.quiet(1, 0);
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err(), "the port is free again");
    });
}

#[::core::prelude::v1::test]
fn a_sign_in_forward_that_served_its_callback_is_replaced_not_reused() {
    let data = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    data.set_nonblocking(true).unwrap();
    let address = format!("http://{}", data.local_addr().unwrap());
    fixture("a_sign_in_forward_that_served_its_callback_is_replaced_not_reused", &address, move |f| {
        let port = free_port();
        let url = f.open_sign_in(port);
        f.approve_sign_in();
        f.start_sign_in(port, "127.0.0.1", DIAL);
        assert_eq!(f.wait_for_open().as_str(), url);
        let data = f.data_listener(data);
        f.callback(&data, port);

        // The page after the callback keeps its connection open, as a
        // keep-alive server would, so the forward stops listening at the end
        // of its grace period but stays until that connection ends.
        let (hold, held) = tokio::sync::oneshot::channel::<()>();
        let page = {
            let data = data.clone();
            f.rt.spawn(async move {
                let (mut ws, request) = data_request(&data).await;
                ws.send(Message::binary(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ndone".to_vec())).await.unwrap();
                let _ = held.await;
                request
            })
        };
        let browser = f.rt.spawn(async move {
            use tokio::io::AsyncReadExt as _;
            let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            tcp.write_all(b"GET /done HTTP/1.1\r\n\r\n").await.unwrap();
            let mut page = vec![0; 42];
            tcp.read_exact(&mut page).await.unwrap();
            tcp
        });
        let connect = f.receive("data.connect");
        f.answer(&connect, json!({"ticket": "AAAAAAAAAAAAAAAAAAAAAA"}));
        let _open_page = f.rt.block_on(browser).unwrap();
        let released = f.update(|ws, _, _| ws.forwards[0].tunnel.port_released());
        f.rt.block_on(async { timeout(SIGN_IN_GRACE + Duration::from_secs(3), released).await })
            .expect("the grace period ended");
        f.quiet(1, 1);

        // Another sign-in for the same port and program gets a new forward
        // that listens, not the one that no longer does.
        f.open_sign_in(port);
        f.approve_sign_in();
        f.close_dial();
        f.start_sign_in(port, "127.0.0.1", DIAL_2);
        f.wait_for_handoff(1);
        f.quiet(2, 1);
        f.update(|ws, _, _| {
            assert_eq!(ws.forwards[0].tunnel.block, DIAL_2);
            assert!(!ws.forwards[0].tunnel.is_closing());
        });
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err(), "the new forward listens on the port");
        let _ = hold.send(());
        assert_eq!(f.rt.block_on(page).unwrap(), b"GET /done HTTP/1.1\r\n\r\n");
    });
}

#[::core::prelude::v1::test]
fn a_reused_sign_in_forward_stays_open_while_its_reply_is_pending() {
    let data = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    data.set_nonblocking(true).unwrap();
    let address = format!("http://{}", data.local_addr().unwrap());
    fixture("a_reused_sign_in_forward_stays_open_while_its_reply_is_pending", &address, move |f| {
        let port = free_port();
        let url = f.open_sign_in(port);
        f.approve_sign_in();
        f.start_sign_in(port, "127.0.0.1", DIAL);
        assert_eq!(f.wait_for_open().as_str(), url);
        let data = f.data_listener(data);

        // While the server takes the reuse's reply, the first sign-in's
        // callback arrives and the first request's limit runs out.
        f.app.advance_clock(Duration::from_secs(9 * 60));
        f.open_sign_in(port);
        f.approve_sign_in();
        let reply = f.reply(true);
        f.callback(&data, port);
        f.app.advance_clock(Duration::from_secs(2 * 60));
        std::thread::sleep(SIGN_IN_GRACE * 3);
        f.answer(&reply, Value::Null);
        assert_eq!(f.wait_for_handoff(1).as_str(), url);
        f.quiet(2, 1);
        f.update(|ws, _, _| assert!(!ws.forwards[0].tunnel.is_closing(), "the reused forward still accepts"));
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err(), "the port still listens");

        // The callback for the request that reused it closes the forward.
        f.callback(&data, port);
        let close = f.next(SIGN_IN_GRACE + Duration::from_secs(3)).expect("the forward closed");
        assert_eq!(close["method"], "block.close");
        assert_eq!(close["payload"], json!({"block_id": DIAL, "session_id": "fixture"}));
        f.answer(&close, Value::Null);
        f.quiet(2, 0);
    });
}

#[::core::prelude::v1::test]
fn reusing_a_sign_in_forward_for_localhost_refuses_a_port_taken_on_ipv6() {
    fixture("reusing_a_sign_in_forward_for_localhost_refuses_a_port_taken_on_ipv6", UNGRANTED, |f| {
        let port = free_port();
        let forward = || json!({"port": port, "host": "localhost", "address": "127.0.0.1"});
        let url = f.open_sign_in_via("127.0.0.1", port, forward(), 1001);
        f.approve_sign_in();
        f.start_sign_in(port, "127.0.0.1", DIAL);
        assert_eq!(f.wait_for_open().as_str(), url);
        let Ok(_ipv6) = std::net::TcpListener::bind(("::1", port)) else {
            eprintln!("skipped: this machine has no IPv6 loopback");
            return;
        };

        // A `localhost` redirect to the same port could reach the other
        // listener on `::1`, so the forward isn't reused.
        f.open_sign_in_via("localhost", port, forward(), 1001);
        f.approve_sign_in();
        let reply = f.reply(false);
        let message = format!("Port {port} is in use on this computer.");
        assert_eq!(reply["payload"]["error"]["message"], message);
        f.answer(&reply, Value::Null);
        f.prompt_free_failure(&format!("Couldn't open the sign-in link: {message}"), 1, 1);
    });
}

#[::core::prelude::v1::test]
fn a_refused_reuse_leaves_an_earlier_callback_to_close_the_forward() {
    let data = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    data.set_nonblocking(true).unwrap();
    let address = format!("http://{}", data.local_addr().unwrap());
    fixture("a_refused_reuse_leaves_an_earlier_callback_to_close_the_forward", &address, move |f| {
        let port = free_port();
        let url = f.open_sign_in(port);
        f.approve_sign_in();
        f.start_sign_in(port, "127.0.0.1", DIAL);
        assert_eq!(f.wait_for_open().as_str(), url);
        let data = f.data_listener(data);

        // The first sign-in's callback ends while the reuse's reply is
        // pending, and the server refuses the reply.
        f.open_sign_in(port);
        f.approve_sign_in();
        let reply = f.reply(true);
        f.callback(&data, port);
        f.refuse(&reply);
        let close = f.next(SIGN_IN_GRACE + Duration::from_secs(3)).expect("the forward closed");
        assert_eq!(close["method"], "block.close");
        assert_eq!(close["payload"], json!({"block_id": DIAL, "session_id": "fixture"}));
        f.answer(&close, Value::Null);
        f.quiet(1, 0);
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok(), "the port is free again");
    });
}

#[::core::prelude::v1::test]
fn a_refused_reuse_leaves_the_forward_to_its_original_limit() {
    fixture("a_refused_reuse_leaves_the_forward_to_its_original_limit", UNGRANTED, |f| {
        let port = free_port();
        let url = f.open_sign_in(port);
        f.approve_sign_in();
        f.start_sign_in(port, "127.0.0.1", DIAL);
        assert_eq!(f.wait_for_open().as_str(), url);

        // The first request's limit runs out while the reuse's reply is
        // pending, and the server refuses the reply.
        f.app.advance_clock(Duration::from_secs(9 * 60));
        f.open_sign_in(port);
        f.approve_sign_in();
        let reply = f.reply(true);
        f.app.advance_clock(Duration::from_secs(2 * 60));
        f.quiet(1, 1);
        f.refuse(&reply);
        f.close_dial();
        f.quiet(1, 0);
    });
}
