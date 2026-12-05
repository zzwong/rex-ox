use std::time::Duration;

use futures::{SinkExt, StreamExt};
use ghostty_vt::{Terminal, terminal::Options};
use rex_core::{control::Event, input::TerminalInput, pane::Pane};
use serde_json::json;
use tokio::{net::TcpListener, sync::mpsc, time::timeout};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::workspace::{
    Msg, SurfaceKey,
    pane_layout::tests::{park, retire, second_stage},
    presenters::Scope,
    tests::{
        TestPeer, accept_test_peer, connect_test_peer, feed_test_terminal, focused_pane_view, install_test_mirror,
        with_test_workspace,
    },
};

const PRESS: &[u8] = b"\x1b[<0;1;1M";
const RELEASE: &[u8] = b"\x1b[<0;1;1m";

#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterReconnect {
    SamePane,
    Replacement,
    ChangedMode,
    AmbiguousFormat,
    MirrorFormatChanged,
    MirrorModeChangedAndBack,
    Busy,
    BusyRefused,
    PendingPaste,
    NewerView,
    NewerViewReplacedPane,
}

impl AfterReconnect {
    fn expects_release(self) -> bool {
        matches!(self, Self::SamePane | Self::NewerView)
    }

    fn replaces_pane(self) -> bool {
        matches!(self, Self::Replacement | Self::NewerViewReplacedPane)
    }
}

async fn expect_pane_request(peer: &mut TestPeer, method: &str) -> Value {
    let frame = timeout(Duration::from_secs(2), peer.next()).await.expect("pane request").unwrap().unwrap();
    let request: Value = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
    assert_eq!(request["method"], "block.method");
    assert_eq!(request["payload"]["session_id"], "s");
    assert_eq!(request["payload"]["block_id"], "b1");
    assert_eq!(request["payload"]["method"], method);
    request
}

async fn expect_report(peer: &mut TestPeer, bytes: &[u8]) -> Value {
    let request = expect_pane_request(peer, "write").await;
    assert_eq!(request["payload"]["args"]["data"], std::str::from_utf8(bytes).unwrap());
    request
}

async fn answer(peer: &mut TestPeer, request: &Value, payload: Value) {
    let reply = json!({"type":"response", "id":request["id"], "seq":0, "payload":payload});
    peer.send(Message::text(reply.to_string())).await.unwrap();
}

fn exercise_recovery(name: &'static str, after: AfterReconnect) {
    exercise_recovery_on(name, after, false, false);
}

fn exercise_recovery_on(name: &'static str, after: AfterReconnect, parked: bool, retire_before_reply: bool) {
    with_test_workspace(module_path!(), name, move |workspace, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let (ctl, mut events, mut peer) = rt.block_on(connect_test_peer(&listener));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (error_tx, mut errors) = mpsc::unbounded_channel();
        let (entity, tab) = workspace
            .update(app, |ws, _, cx| {
                crate::workspace::tests::bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                ws.rt = rt.handle().clone();
                ws.msg_tx = tx;
                ws.input = Some(TerminalInput::new(ctl.clone(), ws.rt.clone(), move |message| {
                    let _ = error_tx.send(message);
                }));
                crate::workspace::tests::bootstrap_test_display(ws, "s", ctl.connection());
                let mut snapshot = focused_pane_view("com.superlogical.terminal.shell");
                let tile = &mut snapshot["windows"][0]["layers"][0];
                tile["kind"] = json!("tiled");
                tile["layout"] = json!({"block_id":"b1"});
                tile["blocks"][0]["owner"] = json!("fixture");
                crate::workspace::tests::show_test_snapshot(ws, snapshot);
                for block in ["b1", "b2"] {
                    let mut terminal = Terminal::new(Options::default()).unwrap();
                    terminal.vt_write(b"\x1b[?1002h");
                    if after == AfterReconnect::AmbiguousFormat {
                        terminal.vt_write(b"\x1b[?1016h");
                    }
                    terminal.vt_write(b"\x1b[?1006h");
                    install_test_mirror(ws, block, Pane::for_terminal(terminal).unwrap());
                    ws.terminals.install_test_follower(block);
                }
                (cx.entity(), ws.snapshot().active_window_id().unwrap().to_owned())
            })
            .unwrap();
        let key = if parked { park(second_stage(&entity, app), Scope::Tab(tab), app) } else { SurfaceKey::Main };
        let press = entity.update(app, |ws, _| {
            ws.with_surface(key, |ws| ws.press_terminal_mouse("b1", PRESS.to_vec(), false)).unwrap().unwrap()
        });
        rt.block_on(async {
            let press = expect_report(&mut peer, PRESS).await;
            answer(&mut peer, &press, json!({})).await;
            // A subsequent ping proves the reader already took the response.
            peer.send(Message::Ping(Vec::new().into())).await.unwrap();
            assert!(matches!(
                timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap(),
                Message::Pong(_)
            ));
            drop(peer);
            assert!(matches!(timeout(Duration::from_secs(2), events.recv()).await.unwrap(), Some(Event::Lost(_))));
        });
        workspace
            .update(app, |ws, _, _| {
                assert!(!ws.is_connected());
                ws.with_surface(key, |ws| {
                    ws.release_terminal_mouse("b1", press, RELEASE.to_vec());
                    assert_eq!(ws.surface.mouse_reports.pending.len(), 1);
                })
                .unwrap();
                if parked {
                    assert!(ws.surface.mouse_reports.pending.is_empty());
                }
            })
            .unwrap();
        let (connection, mut peer) = rt.block_on(async {
            let peer = accept_test_peer(&listener, true).await;
            let Some(Event::Back { connection, resumed: true }) =
                timeout(Duration::from_secs(2), events.recv()).await.unwrap()
            else {
                panic!("no resumed connection");
            };
            (connection, peer)
        });
        workspace
            .update(app, |ws, _, cx| {
                crate::workspace::tests::accept_test_terminal_generation(ws, false);
                let mut view = ws.snapshot().raw().clone();
                view["revision"] = json!(1);
                let replace_pane = |view: &mut Value| {
                    view["windows"][0]["focused_block_id"] = json!("b2");
                    view["windows"][0]["layers"][0]["blocks"][0]["block_id"] = json!("b2");
                    view["windows"][0]["layers"][0]["layout"]["block_id"] = json!("b2");
                };
                if matches!(after, AfterReconnect::NewerView | AfterReconnect::NewerViewReplacedPane) {
                    let mut newer = view.clone();
                    newer["revision"] = json!(2);
                    if after.replaces_pane() {
                        replace_pane(&mut newer);
                    }
                    ws.on_view(newer);
                } else if after.replaces_pane() {
                    replace_pane(&mut view);
                }
                ws.on_msg(
                    Msg::RecoveredView {
                        control_id: ws.incarnation(),
                        attach_outcome: None,
                        connection,
                        session: "s".into(),
                        lease: ShownLease::Confirmed,
                        restoring: false,
                        view: Ok(view),
                    },
                    cx,
                );
                if matches!(after, AfterReconnect::NewerView | AfterReconnect::NewerViewReplacedPane) {
                    assert_eq!(ws.view_floor(), 2);
                }
            })
            .unwrap();
        if !after.replaces_pane() {
            let checked = rt.block_on(async {
                let modes = expect_pane_request(&mut peer, "modes").await;
                let mut live = Terminal::new(Options::default()).unwrap();
                live.vt_write(b"\x1b[?1002h");
                if after != AfterReconnect::ChangedMode {
                    live.vt_write(b"\x1b[?1006h");
                }
                if after == AfterReconnect::AmbiguousFormat {
                    live.vt_write(b"\x1b[?1016h");
                }
                let flags =
                    MouseMode::DEC_MODES.map(|mode| json!({"number": mode.value(), "set": live.mode(mode).unwrap()}));
                answer(&mut peer, &modes, json!({"screen": "primary", "modes": flags})).await;
                timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap()
            });
            assert!(matches!(&checked, Msg::MouseModeChecked(_)));
            if retire_before_reply {
                retire(&entity, key, app);
            }
            let _paste = workspace
                .update(app, |ws, _, cx| {
                    let paste =
                        (after == AfterReconnect::PendingPaste).then(|| ws.focus_order.track_pane_input(connection));
                    if after == AfterReconnect::MirrorFormatChanged {
                        // Resetting an already clear flag still changes the encoder's format.
                        ws.terminals.feed_fixture_locally("b1", b"\x1b[?1005l");
                    }
                    if after == AfterReconnect::MirrorModeChangedAndBack {
                        feed_test_terminal(ws, "b1", b"\x1b[?1002l");
                        feed_test_terminal(ws, "b1", b"\x1b[?1002h");
                    }
                    if matches!(after, AfterReconnect::Busy | AfterReconnect::BusyRefused) {
                        ws.input.as_ref().unwrap().write("s", "b1", b"earlier input");
                    }
                    ws.on_msg(checked, cx);
                    if paste.is_some() {
                        assert!(
                            ws.surface.mouse_reports.pending.is_empty(),
                            "stale recovery must be discarded, not queued"
                        );
                    }
                    paste
                })
                .unwrap();
            if matches!(after, AfterReconnect::Busy | AfterReconnect::BusyRefused) {
                rt.block_on(async {
                    let request = expect_report(&mut peer, b"earlier input").await;
                    if after == AfterReconnect::BusyRefused {
                        let error = json!({"type":"response", "id":request["id"], "seq":0,
                            "error":{"code":"refused", "message":"no write"}});
                        peer.send(Message::text(error.to_string())).await.unwrap();
                        assert!(
                            timeout(Duration::from_secs(2), errors.recv()).await.unwrap().unwrap().contains("refused")
                        );
                    } else {
                        answer(&mut peer, &request, json!({})).await;
                    }
                });
            }
            if after == AfterReconnect::BusyRefused {
                workspace
                    .update(app, |ws, _, _| {
                        assert!(
                            ws.press_terminal_mouse("b1", PRESS.to_vec(), false).is_some(),
                            "discarded recovery still blocks new clicks"
                        );
                    })
                    .unwrap();
                rt.block_on(async {
                    let next_press = expect_report(&mut peer, PRESS).await;
                    answer(&mut peer, &next_press, json!({})).await;
                });
            }
        }
        rt.block_on(async {
            if after.expects_release() && !retire_before_reply {
                let release = expect_report(&mut peer, RELEASE).await;
                answer(&mut peer, &release, json!({})).await;
            }
            let unexpected = timeout(Duration::from_millis(100), peer.next()).await;
            assert!(unexpected.is_err(), "unexpected request after recovery: {unexpected:?}");
            ctl.close();
        });
    });
}

#[::core::prelude::v1::test]
fn a_live_release_waiting_for_its_press_survives_a_mode_change() {
    with_test_workspace(
        module_path!(),
        "a_live_release_waiting_for_its_press_survives_a_mode_change",
        |workspace, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
            let (ctl, _events, mut peer) = rt.block_on(connect_test_peer(&listener));
            workspace
                .update(app, |ws, _, _| {
                    crate::workspace::tests::bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                    ws.input = Some(TerminalInput::new(ctl.clone(), rt.handle().clone(), |_| {}));
                    crate::workspace::tests::bootstrap_test_display(ws, "s", ctl.connection());
                    let mut terminal = Terminal::new(Options::default()).unwrap();
                    terminal.vt_write(b"\x1b[?1000h\x1b[?1006h");
                    install_test_mirror(ws, "b1", Pane::for_terminal(terminal).unwrap());
                    let press = ws.press_terminal_mouse("b1", PRESS.to_vec(), false).unwrap();
                    ws.release_terminal_mouse("b1", press, RELEASE.to_vec());
                    feed_test_terminal(ws, "b1", b"\x1b[?1000l\x1b[?1002h");
                })
                .unwrap();
            rt.block_on(async {
                let press = expect_report(&mut peer, PRESS).await;
                answer(&mut peer, &press, json!({})).await;
                let release = expect_report(&mut peer, RELEASE).await;
                answer(&mut peer, &release, json!({})).await;
                ctl.close();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn a_recovered_view_releases_only_in_the_original_pane() {
    exercise_recovery("a_recovered_view_releases_only_in_the_original_pane", AfterReconnect::SamePane);
}

#[::core::prelude::v1::test]
fn a_recovered_mouse_release_returns_to_its_parked_surface() {
    exercise_recovery_on(
        "a_recovered_mouse_release_returns_to_its_parked_surface",
        AfterReconnect::SamePane,
        true,
        false,
    );
}

#[::core::prelude::v1::test]
fn a_mouse_mode_reply_for_a_retired_surface_does_not_recover_a_release() {
    exercise_recovery_on(
        "a_mouse_mode_reply_for_a_retired_surface_does_not_recover_a_release",
        AfterReconnect::SamePane,
        true,
        true,
    );
}

#[::core::prelude::v1::test]
fn a_stream_mouse_mode_change_invalidates_a_parked_release() {
    exercise_recovery_on(
        "a_stream_mouse_mode_change_invalidates_a_parked_release",
        AfterReconnect::MirrorModeChangedAndBack,
        true,
        false,
    );
}

#[::core::prelude::v1::test]
fn a_replacement_pane_never_gets_a_release() {
    exercise_recovery("a_replacement_pane_never_gets_a_release", AfterReconnect::Replacement);
}

#[::core::prelude::v1::test]
fn a_pane_with_changed_mouse_mode_never_gets_a_release() {
    exercise_recovery("a_pane_with_changed_mouse_mode_never_gets_a_release", AfterReconnect::ChangedMode);
}

#[::core::prelude::v1::test]
fn matching_dec_flags_do_not_prove_cells_and_pixels_are_interchangeable() {
    exercise_recovery(
        "matching_dec_flags_do_not_prove_cells_and_pixels_are_interchangeable",
        AfterReconnect::AmbiguousFormat,
    );
}

#[::core::prelude::v1::test]
fn recovery_checks_the_mirrors_effective_format_even_if_its_flags_match() {
    exercise_recovery(
        "recovery_checks_the_mirrors_effective_format_even_if_its_flags_match",
        AfterReconnect::MirrorFormatChanged,
    );
}

#[::core::prelude::v1::test]
fn a_recovered_release_does_not_wait_behind_earlier_input() {
    exercise_recovery("a_recovered_release_does_not_wait_behind_earlier_input", AfterReconnect::Busy);
}

#[::core::prelude::v1::test]
fn a_recovered_release_does_not_overtake_a_pending_paste() {
    exercise_recovery("a_recovered_release_does_not_overtake_a_pending_paste", AfterReconnect::PendingPaste);
}

#[::core::prelude::v1::test]
fn refused_input_does_not_leave_a_recovered_release_blocking_later_presses() {
    exercise_recovery(
        "refused_input_does_not_leave_a_recovered_release_blocking_later_presses",
        AfterReconnect::BusyRefused,
    );
}

#[::core::prelude::v1::test]
fn a_confirmed_attachment_recovers_using_the_newer_accepted_view() {
    exercise_recovery("a_confirmed_attachment_recovers_using_the_newer_accepted_view", AfterReconnect::NewerView);
}

#[::core::prelude::v1::test]
fn a_stale_confirmed_view_cannot_restore_a_removed_pane() {
    exercise_recovery("a_stale_confirmed_view_cannot_restore_a_removed_pane", AfterReconnect::NewerViewReplacedPane);
}
