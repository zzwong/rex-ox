use super::*;
use crate::{
    settings::Settings,
    workspace::{
        creation_tests::drive_until,
        remote_control::State,
        tests::{
            TestPeer, focused_pane_view, test_control_peer, test_workspace_root_at,
            with_test_clipboard_workspace_configured,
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
    crate::workspace::tests::show_test_session(ws, "fixture");
    ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), ws.shown_id().to_owned()));
    let connection = ctl.connection();
    crate::workspace::tests::bootstrap_test_control(ws, ctl, connection);
    crate::workspace::tests::mark_test_attached(ws);
    let mut snapshot = focused_pane_view("com.superlogical.terminal.shell");
    snapshot["windows"][0]["layers"][0]["blocks"][0]["creator_name"] = json!("com.superlogical.terminal");
    crate::workspace::tests::show_test_snapshot(ws, snapshot);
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

struct Fixture<'a> {
    window: WindowHandle<Workspace>,
    app: &'a mut TestApp,
    rt: Runtime,
    peer: TestPeer,
    events: mpsc::UnboundedReceiver<Event>,
    path: PathBuf,
    settings: Settings,
}

fn fixture(name: &str, address: &str, run: impl FnOnce(&mut Fixture<'_>)) {
    with_test_clipboard_workspace_configured(
        module_path!(),
        name,
        |child, home| {
            child.env(links::OPEN_LOG_ENV, home.join("open.log"));
        },
        |template, app| {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            let path = Settings::settings_path().unwrap();
            let settings = profile(&path);
            let (ctl, events, peer) = rt.block_on(test_control_peer());
            let window = app.update(|cx| {
                let handle = template.read(cx).unwrap().rt.clone();
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| test_workspace_root_at(&handle, address, window, cx))
                })
                .unwrap()
            });
            app.update(|cx| window.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.update(|cx| {
                window
                    .update(cx, |ws, _, _| {
                        ws.rt = rt.handle().clone();
                        attach(ws, ctl, &settings, address);
                    })
                    .unwrap();
            });
            run(&mut Fixture { window, app, rt, peer, events, path, settings });
        },
    );
}

impl Fixture<'_> {
    fn update<R>(&mut self, f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R) -> R {
        self.app.update(|cx| self.window.update(cx, f).unwrap())
    }

    fn open(&mut self, url: &str) {
        self.update(|ws, _, cx| request(ws, cx, url, 10_000));
        self.app.run_until_parked();
    }

    fn prompted(&mut self) -> bool {
        self.update(|_, window, _| window.has_active_prompt())
    }

    fn click_link_choice(&mut self, approve: bool) {
        self.app.update(|cx| {
            cx.update_window(self.window.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                let size = window.viewport_size();
                // A loopback authority and sending host occupy two detail lines.
                let position = point(size.width / 2., size.height / 2. + px(if approve { 47. } else { 22. }));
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

    fn next(&mut self, wait: Duration) -> Option<Value> {
        let end = Instant::now() + wait;
        while Instant::now() < end {
            self.app.run_until_parked();
            if let Ok(msg) = self.rt.block_on(async { timeout(Duration::from_millis(5), self.peer.next()).await }) {
                match msg.unwrap().unwrap() {
                    Message::Text(text) => return Some(serde_json::from_str(&text).unwrap()),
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

    fn answer(&mut self, rpc: &Value, payload: Value) {
        let response = json!({"type": "response", "id": rpc["id"], "seq": 2, "payload": payload});
        self.rt.block_on(self.peer.send(Message::text(response.to_string()))).unwrap();
    }

    fn quiet(&mut self, handoffs: usize, forwards: usize) {
        assert_eq!(self.next(Duration::from_millis(60)), None, "no more calls expected");
        assert_eq!(self.opened().lines().count(), handoffs);
        self.update(|ws, _, _| assert_eq!(ws.forwards.len(), forwards));
    }

    fn opened(&self) -> String {
        std::fs::read_to_string(std::env::var_os(links::OPEN_LOG_ENV).unwrap()).unwrap_or_default()
    }

    fn wait_for_open(&mut self) -> Url {
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            self.app.run_until_parked();
            if let Some(url) = self.opened().lines().next() {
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

    fn dial(&mut self) -> Value {
        let list = self.receive("block_creator.list");
        self.discover(&list);
        let new = self.receive("session.new_block");
        assert_eq!(new["payload"]["flavor"], tunnel::DIAL);
        assert_eq!(new["payload"]["options"]["host"], "localhost");
        assert_eq!(new["payload"]["options"]["port"], 54321);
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
        let lost = f.rt.block_on(async {
            f.peer.get_mut().shutdown().await.unwrap();
            timeout(Duration::from_secs(3), f.events.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(lost, Event::Lost(_)));
        f.update(|ws, window, cx| ws.on_event(lost, window, cx));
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
