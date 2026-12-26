use futures::{SinkExt, StreamExt};
use ghostty_vt::{Terminal, terminal::Options};
use tokio::{runtime::Runtime, time::timeout};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::workspace::presenters::Scope;

pub(super) const FS: &str = "com.superlogical.fs";
const ACTION: &str = "com.superlogical.fs.rename";

pub(super) fn scoped(key: &str, creator: &str) -> Value {
    json!({"keys":[key], "action":ACTION, "block_type":creator})
}

pub(super) struct Fixture {
    pub owner: WindowHandle<Workspace>,
    pub(super) input: AnyWindowHandle,
    peer: TestPeer,
    pub rt: Runtime,
}

impl Fixture {
    fn new(owner: WindowHandle<Workspace>, app: &mut App, pane_window: bool) -> Self {
        let (rt, peer, input) = owner
            .update(app, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                ws.theme_delivery.suspend();
                let mut view = focused_pane_view(session::SHELL_FLAVOR);
                view["revision"] = json!(1);
                view["session_id"] = json!(ws.shown_id());
                let layer = &mut view["windows"][0]["layers"][0];
                layer["kind"] = json!("tiled");
                layer["layout"] =
                    json!({"split":{"direction":"horizontal","before":{"block_id":"b1"},"after":{"block_id":"b2"}}});
                layer["blocks"][0]["creator_name"] = json!(FS);
                layer["blocks"].as_array_mut().unwrap().push(json!({
                    "block_id":"b2", "creator_name":"com.superlogical.terminal", "flavor":session::SHELL_FLAVOR,
                    "ui":["terminal"],
                }));
                show_test_snapshot(ws, view);
                for id in ["b1", "b2"] {
                    let mut term = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    term.vt_write(b"\x1b[>11uone\r\ntwo\r\nthree");
                    seed_test_terminal_follower(ws, id);
                    install_test_mirror(ws, id, Pane::for_terminal(term).unwrap());
                }
                let input =
                    if pane_window { ws.open_test_presenter_scope(Scope::Tab("w1".into()), cx) } else { owner.into() };
                ws.terminals.set_size_presenters(Default::default());
                (rt, peer, input)
            })
            .unwrap();
        let fixture = Self { owner, input, peer, rt };
        fixture.paint(app);
        fixture
    }

    fn paint(&self, app: &mut App) {
        app.update_window(self.input, |_, window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        })
        .unwrap();
    }

    fn keymap(&self, app: &mut App, bindings: Vec<Value>) {
        self.owner.update(app, |ws, _, _| ws.take_keymap(&json!({"bindings": bindings}))).unwrap();
    }

    pub fn focus(&self, app: &mut App, pane: &str) {
        self.owner
            .update(app, |ws, _, _| {
                let mut view = ws.snapshot().raw().clone();
                view["windows"][0]["focused_block_id"] = json!(pane);
                view["revision"] = json!(view["revision"].as_u64().unwrap() + 1);
                ws.on_view(view);
                ws.terminals.set_size_presenters(Default::default());
            })
            .unwrap();
        self.paint(app);
        app.update_window(self.input, |_, window, cx| {
            window.simulate_next_frame(cx);
            window.simulate_next_frame(cx);
        })
        .unwrap();
    }

    pub fn key(
        &self,
        app: &mut App,
        name: &'static str,
        code: u32,
        action: &str,
        commit: Option<&str>,
    ) -> (bool, bool) {
        let mut keystroke = Keystroke::parse(name).unwrap();
        keystroke.key_char = name.chars().next().filter(|_| name.len() == 1).map(|c| c.to_string());
        if action == "release" {
            terminal_keys::TEST_UP.set(Some((code, Modifiers::default())));
            let dispatched = self.dispatch(app, PlatformInput::KeyUp(KeyUpEvent { keystroke }));
            terminal_keys::TEST_UP.set(None);
            dispatched
        } else {
            terminal_keys::TEST_DOWN.set(Some(code));
            let dispatched = self.dispatch(
                app,
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke,
                    is_held: action == "repeat",
                    prefer_character_input: false,
                }),
            );
            if let Some(text) = commit {
                send_ime_text(self.input, text, true, app);
            }
            terminal_keys::TEST_DOWN.set(None);
            dispatched
        }
    }

    fn dispatch(&self, app: &mut App, event: PlatformInput) -> (bool, bool) {
        app.update_window(self.input, |_, window, cx| {
            assert!(window.is_window_active());
            let result = window.dispatch_event(event, cx);
            (result.propagate, result.default_prevented)
        })
        .unwrap()
    }

    pub(super) fn receive(&mut self, method: &str) -> Value {
        let request = self.next_request(Duration::from_secs(2)).unwrap_or_else(|| panic!("missing {method} request"));
        assert_eq!(request["method"], method, "{request}");
        self.reply(&request, json!({"handled":false}));
        request["payload"].clone()
    }

    pub fn next_request(&mut self, within: Duration) -> Option<Value> {
        let request = self.rt.block_on(async { timeout(within, self.peer.next()).await }).ok()?;
        Some(serde_json::from_str(&request.unwrap().unwrap().into_text().unwrap()).unwrap())
    }

    pub fn reply(&mut self, request: &Value, payload: Value) {
        let reply = json!({"type":"response", "id":request["id"], "seq":0, "payload":payload});
        self.rt.block_on(self.peer.send(Message::text(reply.to_string()))).unwrap();
    }

    pub(super) fn keys(&mut self, want: &[(&str, &str)]) -> Vec<Value> {
        want.iter()
            .map(|(action, text)| {
                let payload = self.receive("client.key");
                assert_eq!(payload["key"]["action"], *action, "{payload}");
                assert_eq!(payload["key"]["text"], *text, "{payload}");
                payload
            })
            .collect()
    }

    pub(super) fn quiet(&mut self) {
        let result = self.rt.block_on(async { timeout(Duration::from_millis(80), self.peer.next()).await });
        assert!(result.is_err(), "unexpected request: {result:?}");
    }
}

fn with_fixture(name: &str, pane: bool, run: impl FnOnce(Fixture, &mut App) + 'static) {
    with_fixture_in(module_path!(), name, pane, run);
}

pub(super) fn with_fixture_in(module: &str, name: &str, pane: bool, run: impl FnOnce(Fixture, &mut App) + 'static) {
    with_test_clipboard_workspace(module, name, move |owner, app| {
        let f = app.update(|cx| Fixture::new(owner, cx, pane));
        app.run_until_parked();
        app.update(|cx| run(f, cx));
    });
}

#[::core::prelude::v1::test]
fn scoped_main_keys_share_the_ordinary_wire_path() {
    compare_keymaps("scoped_main_keys_share_the_ordinary_wire_path", false);
}

#[::core::prelude::v1::test]
fn scoped_presenter_keys_share_the_ordinary_wire_path() {
    compare_keymaps("scoped_presenter_keys_share_the_ordinary_wire_path", true);
}

fn compare_keymaps(name: &str, pane_window: bool) {
    with_fixture(name, pane_window, move |mut f, app| {
        let mut ordinary = None;
        for creator in [None, Some("example.other"), Some(FS)] {
            f.focus(app, "b1");
            f.keymap(
                app,
                creator
                    .into_iter()
                    .flat_map(|creator| ["n", "f5", "e", "left"].map(|key| scoped(key, creator)))
                    .collect(),
            );
            f.key(app, "f5", 71, "press", None);
            f.key(app, "f5", 71, "repeat", None);
            f.key(app, "f5", 71, "release", None);
            let mut wire = f.keys(&[("press", ""), ("repeat", ""), ("release", "")]);
            f.key(app, "n", 57, "press", Some("n"));
            f.key(app, "n", 57, "release", None);
            wire.extend(f.keys(&[("press", "n"), ("release", "")]));
            f.key(app, "n", 57, "press", Some("日本"));
            wire.extend(f.keys(&[("press", "日"), ("press", "本")]));
            send_ime_text(f.input, "´", false, app);
            f.key(app, "e", 26, "press", Some("é"));
            wire.extend(f.keys(&[("press", "é")]));
            f.key(app, "n", 57, "press", None);
            f.focus(app, "b2");
            send_ime_text(f.input, "n", true, app);
            wire.extend(f.keys(&[("press", "n")]));
            f.focus(app, "b1");
            f.key(app, "f5", 71, "press", None);
            wire.extend(f.keys(&[("press", "")]));
            f.focus(app, "b2");
            f.key(app, "f5", 71, "repeat", None);
            if pane_window {
                wire.extend(f.keys(&[("repeat", "")]));
            }
            f.key(app, "f5", 71, "release", None);
            wire.extend(f.keys(&[("release", "")]));
            f.quiet();
            if let Some(ordinary) = &ordinary {
                assert_eq!(&wire, ordinary, "creator: {creator:?}");
            } else {
                ordinary = Some(wire);
            }
        }
    });
}

#[::core::prelude::v1::test]
fn scoped_main_keys_win_before_app_and_host_shortcuts() {
    compare_shortcuts("scoped_main_keys_win_before_app_and_host_shortcuts", false);
}

#[::core::prelude::v1::test]
fn scoped_presenter_keys_win_before_app_and_host_shortcuts() {
    compare_shortcuts("scoped_presenter_keys_win_before_app_and_host_shortcuts", true);
}

fn compare_shortcuts(name: &str, pane_window: bool) {
    with_fixture(name, pane_window, move |mut f, app| {
        f.owner
            .update(app, |ws, _, _| {
                start_ordered_worker(ws, &f.rt);
                let clear = ws.settings.shortcuts.iter_mut().find(|e| e.id == "pane.clear_terminal").unwrap();
                clear.custom_keys = Some(vec!["F6".into()]);
            })
            .unwrap();
        f.keymap(app, vec![scoped("f5", FS), scoped("f6", FS), json!({"keys":["f5"], "action":"pane.zoom"})]);
        for (key, code) in [("f5", 71), ("f6", 72)] {
            f.key(app, key, code, "press", None);
            f.keys(&[("press", "")]);
            f.key(app, key, code, "release", None);
            f.keys(&[("release", "")]);
        }
        f.key(app, "f5", 71, "press", None);
        f.keys(&[("press", "")]);
        f.focus(app, "b2");
        f.key(app, "f5", 71, "repeat", None);
        if pane_window {
            f.keys(&[("repeat", "")]);
        }
        f.key(app, "f5", 71, "release", None);
        f.keys(&[("release", "")]);
        f.key(app, "f6", 72, "press", None);
        assert_eq!(f.receive("block.method")["method"], "clear");
        f.key(app, "f5", 71, "press", None);
        f.receive("session.zoom_block");
        if pane_window {
            f.receive("session.view");
        }
        f.quiet();
    });
}

#[::core::prelude::v1::test]
fn tapping_right_does_not_steal_presenter_left_repeat() {
    with_fixture("tapping_right_does_not_steal_presenter_left_repeat", true, |mut f, app| {
        f.key(app, "left", 113, "press", None);
        f.key(app, "right", 114, "press", None);
        f.key(app, "right", 114, "release", None);
        f.key(app, "left", 113, "repeat", None);
        f.key(app, "left", 113, "release", None);
        let keys = f.keys(&[("press", ""), ("press", ""), ("release", ""), ("repeat", ""), ("release", "")]);
        assert_eq!(keys[3]["key"]["key"], "arrow_left");
        f.quiet();
    });
}

#[::core::prelude::v1::test]
fn composing_key_clears_the_main_windows_pending_sequence() {
    with_fixture("composing_key_clears_the_main_windows_pending_sequence", false, |mut f, app| {
        let owner = f.owner;
        f.keymap(app, vec![json!({"keys":["ctrl+k","enter"],"action":"client.tab.new"})]);
        f.key(app, "ctrl-k", 45, "press", None);
        assert_eq!(owner.read(app).unwrap().key_state.pending.len(), 1);
        send_ime_text(f.input, "´", false, app);
        f.key(app, "dead_acute", 48, "press", None);
        f.key(app, "e", 26, "press", Some("é"));
        f.key(app, "enter", 36, "press", None);
        f.keys(&[("press", "é"), ("press", "\r")]);
        f.quiet();
    });
}

#[::core::prelude::v1::test]
fn copy_mode_keeps_its_keys_and_consumes_a_scoped_key() {
    with_fixture("copy_mode_keeps_its_keys_and_consumes_a_scoped_key", false, |mut f, app| {
        let owner = f.owner;
        f.keymap(app, vec![scoped("n", FS), scoped("f", FS), scoped("f6", FS)]);
        owner
            .update(app, |ws, window, cx| {
                ws.command_in(Command::CopyMode, window, cx);
                assert!(ws.surface.copy.is_some());
            })
            .unwrap();
        f.key(app, "n", 57, "press", None);
        f.key(app, "n", 57, "repeat", None);
        f.key(app, "n", 57, "release", None);
        f.quiet();
        f.key(app, "f", 41, "press", None);
        assert!(owner.read(app).unwrap().surface.copy.as_ref().unwrap().awaiting_find_char());
        owner
            .update(app, |ws, window, cx| {
                let copy = ws.surface.copy.take().unwrap();
                ws.leave_copy_mode(copy, cx);
                ws.command_in(Command::CopyMode, window, cx);
                ws.take_keymap(&json!({"bindings":[scoped("f6",FS)],"modes":[{"name":"nav", "blocked":[["f6"]]}]}));
                ws.key_state.enter("nav", false);
            })
            .unwrap();
        f.key(app, "f6", 72, "press", None);
        f.keys(&[("press", "")]);
        f.quiet();
    });
}

#[::core::prelude::v1::test]
fn copy_mode_leaves_later_input_method_commits_alone() {
    with_fixture("copy_mode_leaves_later_input_method_commits_alone", false, |mut f, app| {
        f.keymap(app, vec![scoped("f6", FS), scoped("n", FS)]);
        for (key, code) in [("j", 44), ("f6", 72), ("n", 57)] {
            f.owner
                .update(app, |ws, window, cx| {
                    ws.command_in(Command::CopyMode, window, cx);
                    assert!(ws.surface.copy.is_some());
                })
                .unwrap();
            let press = f.key(app, key, code, "press", None);
            let repeat = f.key(app, key, code, "repeat", None);
            f.key(app, key, code, "release", None);
            f.quiet();
            f.owner
                .update(app, |ws, _, cx| {
                    let copy = ws.surface.copy.take().unwrap();
                    ws.leave_copy_mode(copy, cx);
                })
                .unwrap();
            send_ime_text(f.input, "日本", true, app);
            f.key(app, "enter", 36, "press", None);
            f.keys(&[("press", "日"), ("press", "本"), ("press", "\r")]);
            f.quiet();
            assert_eq!(press, (false, false), "press of {key}");
            assert_eq!(repeat, press, "repeat of {key}");
        }
    });
}

#[::core::prelude::v1::test]
fn presenter_scoped_press_owns_repeats_after_modifier_release() {
    presenter_scoped_repeat("presenter_scoped_press_owns_repeats_after_modifier_release", false);
}

#[::core::prelude::v1::test]
fn presenter_scoped_press_owns_repeats_after_reload() {
    presenter_scoped_repeat("presenter_scoped_press_owns_repeats_after_reload", true);
}

fn presenter_scoped_repeat(name: &str, reload: bool) {
    with_fixture(name, true, move |mut f, app| {
        f.owner.update(app, |ws, _, _| start_ordered_worker(ws, &f.rt)).unwrap();
        let zoom = json!({"keys":["f5"],"action":"pane.zoom"});
        let (scope, press) = if reload { ("f5", "f5") } else { ("ctrl+f5", "ctrl-f5") };
        f.keymap(app, vec![scoped(scope, FS), zoom.clone()]);
        f.key(app, press, 71, "press", None);
        f.keys(&[("press", "")]);
        if reload {
            f.keymap(app, vec![zoom]);
        }
        f.key(app, "f5", 71, "repeat", None);
        f.key(app, "f5", 71, "release", None);
        f.keys(&[("repeat", ""), ("release", "")]);
        f.quiet();
    });
}

#[::core::prelude::v1::test]
fn presenter_scoped_key_held_across_focus_loss_never_becomes_a_shortcut() {
    let name = "presenter_scoped_key_held_across_focus_loss_never_becomes_a_shortcut";
    with_test_clipboard_workspace(module_path!(), name, |owner, app| {
        let mut f = app.update(|cx| Fixture::new(owner, cx, true));
        app.run_until_parked();
        app.update(|cx| {
            f.owner.update(cx, |ws, _, _| start_ordered_worker(ws, &f.rt)).unwrap();
            f.keymap(cx, vec![scoped("f5", FS), json!({"keys":["f5"],"action":"pane.zoom"})]);
            f.key(cx, "f5", 71, "press", None);
        });
        f.keys(&[("press", "")]);
        app.update(|cx| f.owner.update(cx, |_, window, _| window.activate_window()).unwrap());
        app.run_until_parked();
        f.keys(&[("release", "")]);
        app.update(|cx| f.paint(cx));
        app.run_until_parked();
        app.update(|cx| f.key(cx, "f5", 71, "repeat", None));
        app.run_until_parked();
        f.quiet();
    });
}

#[::core::prelude::v1::test]
fn presenter_repeat_can_finish_a_sequence_with_or_without_an_unrelated_scope() {
    for creator in [None, Some("example.other")] {
        with_fixture(
            "presenter_repeat_can_finish_a_sequence_with_or_without_an_unrelated_scope",
            true,
            move |mut f, app| {
                f.owner.update(app, |ws, _, _| start_ordered_worker(ws, &f.rt)).unwrap();
                let mut bindings = vec![json!({"keys":["ctrl+k", "f5"], "action":"pane.zoom"})];
                bindings.extend(creator.map(|creator| scoped("f5", creator)));
                f.keymap(app, bindings);
                f.key(app, "f5", 71, "press", None);
                f.keys(&[("press", "")]);
                f.key(app, "ctrl-k", 45, "press", None);
                f.key(app, "ctrl-k", 45, "release", None);
                f.key(app, "f5", 71, "repeat", None);
                f.receive("session.zoom_block");
                f.receive("session.view");
                f.quiet();
            },
        );
    }
}

#[::core::prelude::v1::test]
fn a_late_map_from_the_previous_host_cannot_reserve_its_scoped_key() {
    with_fixture("a_late_map_from_the_previous_host_cannot_reserve_its_scoped_key", false, |mut f, app| {
        let owner = f.owner;
        let global = json!({"keys":["f5"],"action":"pane.zoom"});
        owner
            .update(app, |ws, _, cx| {
                let previous = ws.incarnation();
                let old = ws.installed_control().unwrap().clone();
                let (new, _, peer) = f.rt.block_on(test_control_peer());
                f.peer = peer;
                assert_eq!(old.connection(), new.connection());
                bootstrap_test_control(ws, new.clone(), new.connection());
                ws.attachments = Some(Attachments::new(new.clone(), new.connection(), ws.shown_id().into()));
                ws.input = Some(TerminalInput::new(new, f.rt.handle().clone(), |_| {}));
                start_ordered_worker(ws, &f.rt);
                ws.take_keymap(&json!({"bindings":[global]}));
                ws.on_msg(
                    Msg::Keymap {
                        client: old.client_id.clone(),
                        incarnation: previous,
                        connection: old.connection(),
                        request: ws.keymap_request,
                        value: Some(json!({"bindings":[scoped("f5", FS), global]})),
                        ready: None,
                    },
                    cx,
                );
                assert_eq!(ws.server_keymap.as_ref().unwrap().block_bindings().count(), 0);
            })
            .unwrap();
        f.key(app, "f5", 71, "press", None);
        f.receive("session.zoom_block");
        f.quiet();
    });
}
