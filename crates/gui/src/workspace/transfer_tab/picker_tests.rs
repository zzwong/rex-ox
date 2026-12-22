use super::*;
use crate::{
    keybind::{self, Chord, Keymap},
    palette::{Action, Mode, PendingAction},
    remote::{Code, Plan},
    tab_menu::{Item, Place},
    workspace::tests::{
        TestPeer, accept_test_peer_with_revision, bootstrap_test_control, focused_pane_view,
        install_test_terminal_peer, seed_test_terminal_follower, show_test_snapshot,
    },
};
use futures::StreamExt;
use gpui_kit::{KeyDownEvent, Keystroke, PlatformInput};

fn fixture(
    name: &str,
    run: impl FnOnce(
        &mut Workspace,
        &mut Window,
        &mut Context<Workspace>,
        &Control,
        &mut ordered_queue::OrderedRx,
        &tokio::runtime::Runtime,
    ) + 'static,
) {
    with_test_workspace(module_path!(), name, |handle, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, _peer) = rt.block_on(test_control_peer());
        let (queue, mut jobs) = ordered_queue::channel();
        handle
            .update(cx, |ws, window, cx| {
                show_active(ws, &ctl, rt.handle(), queue);
                load_sessions(ws, &["s", "birch", "d"]);
                run(ws, window, cx, &ctl, &mut jobs, &rt);
            })
            .unwrap();
        ctl.close();
    });
}

fn open(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    ws.command_in(Command::MoveTabToChosenSession, window, cx);
    assert!(matches!(ws.palette.as_ref().map(|p| &p.mode), Some(Mode::MoveTabToSession(_))));
}

fn search(ws: &mut Workspace, query: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    let p = ws.palette.as_mut().unwrap();
    p.input.update(cx, |input, cx| input.set_value(query, window, cx));
    p.refilter(cx);
}

fn destination(ws: &Workspace) -> Option<(String, String)> {
    let p = ws.palette.as_ref().unwrap();
    let Action::MoveTabToSession(_, id) = p.chosen()? else { panic!("unexpected picker action") };
    Some((id, p.chosen_item().unwrap().title.clone()))
}

fn render(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let theme = ws.saved_theme.clone();
    let _ = ws.palette_overlay_in(&theme, Instant::now(), &mut false, window.viewport_size(), cx);
}

#[::core::prelude::v1::test]
fn picker_updates_in_sidebar_order_without_retargeting_a_removed_selection() {
    fixture("picker_updates_in_sidebar_order_without_retargeting_a_removed_selection", |ws, window, cx, _, jobs, _| {
        let load = |ws: &mut Workspace, entries: &[(&str, &str)]| {
            ws.sessions.load(
                entries.iter().map(|(id, label)| SessionEntry { id: (*id).into(), label: (*label).into() }).collect(),
                0,
                ws.sessions.epoch(),
            );
        };
        load(ws, &[("s", "Source"), ("d", "Lab"), ("ending", "Ending"), ("a", "Lab"), ("c", "")]);
        ws.ending.insert("ending".into());
        open(ws, window, cx);
        let listed = |ws: &mut Workspace| {
            let p = ws.palette.as_mut().unwrap();
            let before = p.selected;
            let mut rows = Vec::new();
            for i in 0.. {
                ws.palette.as_mut().unwrap().selected = i;
                let Some(row) = destination(ws) else { break };
                rows.push(row);
            }
            ws.palette.as_mut().unwrap().selected = before;
            rows
        };
        let expected = |rows: &[(&str, &str)]| {
            rows.iter().map(|(id, name)| ((*id).into(), (*name).into())).collect::<Vec<(String, String)>>()
        };
        assert_eq!(
            listed(ws),
            expected(&[("d", "Lab, session 2 of 2"), ("a", "Lab, session 1 of 2"), ("c", "untitled")])
        );
        load(ws, &[("a", "Lab"), ("s", "Source"), ("d", "Renamed"), ("c", "")]);
        render(ws, window, cx);
        assert_eq!(listed(ws), expected(&[("a", "Lab"), ("d", "Renamed"), ("c", "untitled")]));
        assert_eq!(destination(ws), Some(("d".into(), "Renamed".into())));
        load(ws, &[("a", "Lab"), ("s", "Source"), ("c", "")]);
        render(ws, window, cx);
        assert_eq!(destination(ws), None);
        ws.palette_accept(window, cx);
        assert!(jobs.try_recv().is_err());
        assert!(ws.palette.is_some());

        load(ws, &[("c", "Toolbox Lab"), ("a", "Lab"), ("s", "Source")]);
        render(ws, window, cx);
        search(ws, "lab", window, cx);
        assert_eq!(listed(ws), expected(&[("c", "Toolbox Lab"), ("a", "Lab")]));
    });
}

#[::core::prelude::v1::test]
fn palette_picker_does_not_replace_a_closed_source_tab_before_opening() {
    fixture("palette_picker_does_not_replace_a_closed_source_tab_before_opening", |ws, window, cx, _, jobs, _| {
        ws.on_view(active_view("s", 6, &["a", "b", "c"]));
        ws.open_palette(Mode::Commands, window, cx);
        search(ws, crate::commands::MOVE_TAB_TO_SESSION, window, cx);
        assert_eq!(ws.palette.as_ref().unwrap().chosen(), Some(Action::Run(Command::MoveTabToChosenSession)));
        assert_eq!(ws.main_tab_id(), Some("a"));
        let now = Instant::now();
        let source_a = ws.tab_session_picker_source(None).unwrap();
        ws.palette_enter_at(false, false, now, window, cx);

        ws.on_view(active_view("s", 7, &["b", "c"]));
        assert_eq!(ws.main_tab_id(), Some("b"));
        ws.palette_enter_at(false, true, now, window, cx);
        assert!(
            matches!(&ws.pending_action, Some(PendingAction::TabSessionPicker { source, .. }) if *source == source_a),
            "held Enter replaced the queued source"
        );
        ws.run_pending(window, cx);

        assert_eq!(ws.palette.as_ref().map(|p| &p.mode), Some(&Mode::Commands));
        assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "Tab move is no longer available");
        ws.palette_enter_at(false, true, now, window, cx);
        assert!(ws.pending_action.is_none(), "held Enter captured a new source");
        ws.run_pending(window, cx);
        assert_eq!(ws.palette.as_ref().map(|p| &p.mode), Some(&Mode::Commands));
        assert!(jobs.try_recv().is_err());

        let source_b = ws.tab_session_picker_source(None).unwrap();
        ws.palette_enter_at(false, false, now, window, cx);
        ws.on_view(active_view("s", 8, &["c", "b"]));
        ws.run_pending(window, cx);
        assert_eq!(ws.palette.as_ref().map(|p| &p.mode), Some(&Mode::MoveTabToSession(source_b)));
        search(ws, "Lab d", window, cx);
        assert_eq!(destination(ws).unwrap().0, "d");
        ws.palette_accept(window, cx);
        assert!(matches!(jobs.try_recv(), Ok(Ordered::TransferTab(job, _)) if job.tab == "b"));
        assert!(jobs.try_recv().is_err());
    });
}

fn menu_move(name: &str, front_on_choice: bool, confirm: bool) {
    fixture(name, move |ws, window, cx, ctl, jobs, _| {
        ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), "s".into()));
        let tab = "other";
        ws.open_tab_menu(tab, Place::Toolbar, gpui_kit::point(px(40.), px(50.)), window, cx);
        ws.run_tab_item(Item::MoveToSession, window, cx);
        assert!(matches!(ws.palette.as_ref().map(|p| &p.mode), Some(Mode::MoveTabToSession(_))));
        assert_eq!(ws.main_tab_id(), Some("w"), "opening the menu or picker selected its tab");
        assert!(jobs.try_recv().is_err(), "opening the picker sent a mutation");
        if front_on_choice {
            ws.on_view(active_view("s", 6, &[tab, "w"]));
        }
        search(ws, "Lab d", window, cx);
        assert_eq!(destination(ws).unwrap().0, "d");
        ws.palette_accept(window, cx);
        assert!(ws.palette.is_none());
        let Ok(Ordered::TransferTab(job, _)) = jobs.try_recv() else { panic!("missing chosen transfer") };
        assert_eq!((job.source.as_str(), job.tab.as_str(), job.destination.as_str()), ("s", tab, "d"));
        assert!(jobs.try_recv().is_err(), "the picker sent more than one move");
        let stamp = Stamp { incarnation: ws.incarnation(), connection: ctl.connection() };
        let outcome = if confirm {
            Outcome::Moved { source_revision: 7, destination_revision: 11 }
        } else {
            Outcome::NotConfirmed
        };
        ws.tab_transferred(stamp, outcome, cx);
        assert_eq!(ws.is_switching(), front_on_choice && confirm);
        if !front_on_choice {
            assert_eq!(ws.main_tab_id(), Some("w"));
        }
        if !confirm {
            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), NOT_CONFIRMED);
            assert!(jobs.try_recv().is_err(), "the unconfirmed move was retried");
        }
    });
}

#[::core::prelude::v1::test]
fn picker_background_tab_stays_in_source() {
    menu_move("picker_background_tab_stays_in_source", false, true);
}

#[::core::prelude::v1::test]
fn picker_follows_the_tab_in_front_at_choice_time() {
    menu_move("picker_follows_the_tab_in_front_at_choice_time", true, true);
}

#[::core::prelude::v1::test]
fn picker_unconfirmed_move_is_not_retried() {
    menu_move("picker_unconfirmed_move_is_not_retried", true, false);
}

enum Change {
    DestinationClosed,
    DestinationEnding,
    TabClosed,
    SessionSwitched,
    ConnectionReplaced,
    MovePending,
    Navigation,
}

fn stale_choice(name: &str, change: Change) {
    use Change::*;
    fixture(name, move |ws, window, cx, ctl, jobs, rt| {
        let mut replacement_peer = None;
        open(ws, window, cx);
        search(ws, "Lab d", window, cx);
        assert_eq!(destination(ws).unwrap().0, "d");
        match change {
            DestinationClosed => load_sessions(ws, &["birch", "s"]),
            DestinationEnding => {
                ws.ending.insert("d".into());
            }
            TabClosed => ws.on_view(active_view("s", 6, &["other", "third"])),
            SessionSwitched => {
                show_test_session(ws, "birch");
                ws.on_view(active_view("birch", 6, &["w", "other"]));
            }
            ConnectionReplaced => {
                let (replacement, events, peer) = rt.block_on(test_control_peer());
                assert_eq!(replacement.connection(), ctl.connection());
                bootstrap_test_control(ws, replacement.clone(), ctl.connection());
                assert!(ws.current_control(ctl.connection()));
                replacement_peer = Some((replacement, events, peer));
            }
            MovePending => {
                ws.tab_transfers.start_new_window(Stamp { incarnation: ws.incarnation(), connection: ctl.connection() })
            }
            Navigation => {
                ws.choose_switch_target();
            }
        }
        assert_eq!(destination(ws).unwrap().0, "d", "the painted choice has not changed yet");
        ws.palette_accept(window, cx);
        assert!(jobs.try_recv().is_err(), "a stale picker choice sent a move");
        assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "Tab move is no longer available");
        if let Some((control, _events, _peer)) = replacement_peer {
            control.close();
        }
    });
}

macro_rules! stale_choices {
    ($($test:ident: $change:ident),+ $(,)?) => {
        $(#[::core::prelude::v1::test]
        fn $test() { stale_choice(stringify!($test), Change::$change); })+
    };
}

stale_choices! {
    picker_destination_closed: DestinationClosed,
    picker_destination_ending: DestinationEnding,
    picker_tab_closed: TabClosed,
    picker_session_switched: SessionSwitched,
    picker_connection_replaced: ConnectionReplaced,
    picker_move_pending: MovePending,
    picker_navigation_changed: Navigation,
}

fn remote_picker(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Result<(), crate::remote::Refusal> {
    ws.perform(Plan::Command { command: Command::MoveTabToChosenSession, block: None }, window, cx)
}

#[::core::prelude::v1::test]
fn picker_remote_request_has_the_same_disabled_reasons() {
    fixture("picker_remote_request_has_the_same_disabled_reasons", |ws, window, cx, ctl, jobs, rt| {
        use TabMoveUnavailable::*;
        let check = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>, reason, code| {
            assert_eq!(ws.tab_session_picker_target(None).err(), Some(NotSent::Unavailable(reason)));
            let refusal = remote_picker(ws, window, cx).unwrap_err();
            assert_eq!(refusal.message, TabMoveUnavailable::message(reason));
            assert_eq!(refusal.code, code);
            assert!(ws.palette.is_none());
        };
        remote_picker(ws, window, cx).unwrap();
        assert!(matches!(ws.palette.as_ref().map(|p| &p.mode), Some(Mode::MoveTabToSession(_))));
        assert!(jobs.try_recv().is_err());
        ws.dismiss_palette(window, cx);
        load_sessions(ws, &["s"]);
        check(ws, window, cx, NoOtherSession, Code::Refused);
        load_sessions(ws, &["s", "d"]);
        let stamp = Stamp { incarnation: ws.incarnation(), connection: ctl.connection() };
        ws.tab_transfers.start_new_window(stamp);
        check(ws, window, cx, MovePending, Code::Refused);
        ws.tab_transfers.finish_new_window(stamp);
        ws.on_view(active_view("s", 6, &["w"]));
        remote_picker(ws, window, cx).expect("a session's only tab can move");
        ws.dismiss_palette(window, cx);
        ws.on_view(view("s", 7, &[]));
        check(ws, window, cx, NoTab, Code::Refused);
        drop(ws.control_state.take_for_disconnect());
        check(ws, window, cx, Disconnected, Code::Refused);
        let (old, _events, _peer) = rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let (ctl, peer) =
                tokio::join!(Control::connect(&endpoint), accept_test_peer_with_revision(&listener, false, 21));
            let (ctl, events) = ctl.unwrap();
            (ctl, events, peer)
        });
        bootstrap_test_control(ws, old.clone(), old.connection());
        ws.on_view(active_view("s", 8, &["w", "other"]));
        check(ws, window, cx, RequiresRevision, Code::NotSupported);
        old.close();
        assert!(jobs.try_recv().is_err());
    });
}

#[::core::prelude::v1::test]
fn picker_held_enter_does_not_accept_the_destination() {
    fixture("picker_held_enter_does_not_accept_the_destination", |ws, window, cx, _, jobs, _| {
        ws.open_palette(Mode::Commands, window, cx);
        search(ws, crate::commands::MOVE_TAB_TO_SESSION, window, cx);
        let now = Instant::now();
        ws.palette_enter_at(false, false, now, window, cx);
        ws.run_pending(window, cx);
        assert_eq!(ws.palette.as_ref().unwrap().depth(), 1);
        search(ws, "Lab d", window, cx);
        assert_eq!(destination(ws).unwrap().0, "d");
        ws.palette_enter_at(false, true, now, window, cx);
        assert!(jobs.try_recv().is_err(), "held Enter sent a transfer");
        assert!(ws.palette.is_some());
        ws.palette_enter_at(false, false, now, window, cx);
        assert!(ws.palette.is_none());
        assert!(
            matches!(jobs.try_recv(), Ok(Ordered::TransferTab(job, _)) if job.tab == "w" && job.destination == "d")
        );
        assert!(jobs.try_recv().is_err());
    });
}

fn dispatch_key(handle: WindowHandle<Workspace>, cx: &mut App, key: &'static str) -> bool {
    cx.update_window(handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        window
            .dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: Keystroke::parse(key).unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            )
            .propagate
    })
    .unwrap()
}

async fn next_terminal_input(peer: &mut TestPeer) -> Value {
    loop {
        let frame = peer.next().await.unwrap().unwrap();
        let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        if request["method"] == "client.key"
            || (request["method"] == "block.method" && request["payload"]["method"] == "write")
        {
            return request;
        }
    }
}

fn assert_no_terminal_input(rt: &tokio::runtime::Runtime, peer: &mut TestPeer) {
    assert!(
        rt.block_on(async { tokio::time::timeout(Duration::from_millis(50), next_terminal_input(peer)).await })
            .is_err()
    );
}

#[::core::prelude::v1::test]
fn picker_escape_consumes_the_event_and_restores_the_previous_focus() {
    const SHORTCUT: &str = "ctrl-alt-shift-j";
    const QUERY: &str = "Move Tab to Session";
    with_test_workspace(
        module_path!(),
        "picker_escape_consumes_the_event_and_restores_the_previous_focus",
        |ws, cx| {
            let (queue, mut jobs) = ordered_queue::channel();
            let (rt, mut peer) = ws
                .update(cx, |ws, window, cx| {
                    let terminal = install_test_terminal_peer(ws);
                    let mut view = focused_pane_view(rex_core::session::SHELL_FLAVOR);
                    view["session_id"] = json!(ws.shown_id());
                    view["windows"][0]["layers"][0]["kind"] = json!("tiled");
                    view["windows"][0]["layers"][0]["layout"] = json!({"block_id":"b1"});
                    view["windows"].as_array_mut().unwrap().push(json!({"window_id":"spare"}));
                    show_test_snapshot(ws, view);
                    seed_test_terminal_follower(ws, "b1");
                    ws.take_keymap(&json!({}));
                    ws.ordered_tx = Some(queue);
                    load_sessions(ws, &["fixture", "d"]);
                    let chord = Chord::from_keystroke(&Keystroke::parse(SHORTCUT).unwrap()).unwrap();
                    keybind::record(&mut ws.settings.shortcuts, "client.tab.move_to_session", &chord).unwrap();
                    ws.keys = Keymap::new(&ws.settings.shortcuts);
                    ws.surface.focus.focus(window, cx);
                    ws.open_palette(Mode::Commands, window, cx);
                    search(ws, QUERY, window, cx);
                    ws.palette_accept(window, cx);
                    ws.run_pending(window, cx);
                    assert_eq!(ws.palette.as_ref().unwrap().depth(), 1);
                    search(ws, "zzzz", window, cx);
                    assert_eq!(destination(ws), None);
                    ws.palette_accept(window, cx);
                    terminal
                })
                .unwrap();
            assert!(!dispatch_key(ws, cx, "escape"), "nested Escape propagated");
            ws.update(cx, |ws, window, cx| {
                let p = ws.palette.as_ref().expect("Escape should go back to the command list");
                assert_eq!(p.mode, Mode::Commands);
                assert_eq!(p.query(cx), QUERY);
                assert!(p.input.read(cx).focus_handle(cx).is_focused(window));
                ws.palette_accept(window, cx);
                ws.run_pending(window, cx);
            })
            .unwrap();
            dispatch_key(ws, cx, "backspace");
            ws.update(cx, |ws, window, cx| {
                let p = ws.palette.as_ref().expect("empty Backspace should still go back");
                assert_eq!(p.mode, Mode::Commands);
                assert_eq!(p.query(cx), QUERY);
                ws.dismiss_palette(window, cx);
            })
            .unwrap();
            assert_no_terminal_input(&rt, &mut peer);
            assert!(jobs.try_recv().is_err());

            for (entry, key) in [("menu", "f5"), ("shortcut", "f6"), ("remote", "f7")] {
                ws.update(cx, |ws, window, cx| match entry {
                    "menu" => {
                        ws.open_tab_menu("spare", Place::Toolbar, gpui_kit::point(px(40.), px(50.)), window, cx);
                        ws.run_tab_item(Item::MoveToSession, window, cx);
                    }
                    "remote" => remote_picker(ws, window, cx).unwrap(),
                    _ => (),
                })
                .unwrap();
                if entry == "shortcut" {
                    assert!(!dispatch_key(ws, cx, SHORTCUT));
                }
                ws.update(cx, |ws, _, _| {
                    let p = ws.palette.as_ref().unwrap();
                    assert!(matches!(p.mode, Mode::MoveTabToSession(_)));
                    assert_eq!(p.depth(), 0);
                })
                .unwrap();
                assert!(!dispatch_key(ws, cx, "escape"), "Escape propagated from {entry}");
                ws.update(cx, |ws, window, _| {
                    assert!(ws.palette.is_none(), "{entry}: Escape did not close the picker");
                    assert!(ws.surface.focus.is_focused(window), "{entry}: terminal focus was not restored");
                })
                .unwrap();
                assert_no_terminal_input(&rt, &mut peer);
                assert!(jobs.try_recv().is_err(), "{entry}: Escape sent a transfer");
                dispatch_key(ws, cx, key);
                let request = rt.block_on(async {
                    tokio::time::timeout(Duration::from_secs(2), next_terminal_input(&mut peer)).await.unwrap()
                });
                assert_eq!(request["method"], "client.key");
                assert_eq!(request["payload"]["key"]["key"], key, "{entry}: fresh key was lost");
            }
        },
    );
}
