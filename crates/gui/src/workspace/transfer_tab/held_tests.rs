use super::*;
use crate::{
    keybind::{self, Chord, Keymap},
    workspace::tests::bootstrap_test_display,
};
use gpui_kit::{KeyDownEvent, Keystroke};

const SHORTCUT: &str = "ctrl-alt-shift-j";

struct Held<'a> {
    ctl: Control,
    jobs: ordered_queue::OrderedRx,
    window: &'a mut Window,
}

impl Held<'_> {
    fn press(&mut self, ws: &mut Workspace, is_held: bool, cx: &mut Context<Workspace>) -> Option<[String; 3]> {
        let keystroke = Keystroke::parse(SHORTCUT).unwrap();
        ws.on_key_down(&KeyDownEvent { keystroke, is_held, prefer_character_input: false }, self.window, cx);
        self.sent()
    }

    fn sent(&mut self) -> Option<[String; 3]> {
        let jobs = std::iter::from_fn(|| self.jobs.try_recv().ok());
        let mut moves = jobs.filter_map(|job| match job {
            Ordered::TransferTab(job, _) => Some([job.source, job.tab, job.destination]),
            _ => None,
        });
        let sent = moves.next();
        assert_eq!(moves.next(), None, "more than one move");
        sent
    }

    fn finish(&self, ws: &mut Workspace, outcome: Outcome, cx: &mut Context<Workspace>) {
        ws.tab_transferred(Stamp { incarnation: ws.incarnation(), connection: self.ctl.connection() }, outcome, cx);
    }

    fn moved(&self, ws: &mut Workspace, cx: &mut Context<Workspace>) {
        self.finish(ws, Outcome::Moved { source_revision: 6, destination_revision: 11 }, cx);
    }

    /// Lands the follow with this tab in front.
    fn land(&self, ws: &mut Workspace, tabs: &[&str], cx: &mut Context<Workspace>) {
        let (shown, mut handoff) = tokio::sync::oneshot::channel();
        let msg = Msg::Switched {
            control_id: ws.incarnation(),
            connection: self.ctl.connection(),
            seq: ws.switches.attempt.unwrap(),
            session_id: "d".into(),
            view: active_view("d", 11, tabs),
            exact: None,
            shown,
            attach_outcome: None,
        };
        ws.on_msg(msg, cx);
        assert!(matches!(handoff.try_recv(), Ok(SwitchHandoff::Shown(_))));
    }
}

/// Another client puts the tab back in the source, still in front.
fn returns(ws: &mut Workspace) {
    ws.on_view(active_view("s", 7, &["w"]));
}

fn with_key(
    module: &str,
    name: &str,
    rex: bool,
    run: impl FnOnce(&mut Workspace, &mut Held, &mut Context<Workspace>) + 'static,
) {
    with_test_workspace(module, name, move |ws, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, _peer) = rt.block_on(test_control_peer());
        ws.update(cx, |ws, window, cx| {
            let (queue, jobs) = ordered_queue::channel();
            bootstrap_test_display(ws, "s", ctl.connection());
            show_active(ws, &ctl, rt.handle(), queue);
            ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), "s".into()));
            load_sessions(ws, &["s", "d", "third"]);
            let action = "client.tab.move_to_next_session";
            if rex {
                ws.take_keymap(&json!({"bindings":[{"keys":["ctrl+alt+shift+j"], "action":action}]}));
            } else {
                let chord = Chord::from_keystroke(&Keystroke::parse(SHORTCUT).unwrap()).unwrap();
                keybind::record(&mut ws.settings.shortcuts, action, &chord).unwrap();
                ws.keys = Keymap::new(&ws.settings.shortcuts);
            }
            run(ws, &mut Held { ctl: ctl.clone(), jobs, window }, cx);
        })
        .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn a_held_move_follows_the_same_tab_into_a_third_session() {
    let name = "a_held_move_follows_the_same_tab_into_a_third_session";
    with_key(module_path!(), name, true, |ws, held, cx| {
        assert_eq!(held.press(ws, false, cx), Some(["s", "w", "d"].map(String::from)));
        held.moved(ws, cx);
        assert_eq!(held.press(ws, true, cx), None, "cannot repeat until the destination is shown");
        held.land(ws, &["w", "sibling"], cx);
        assert_eq!(ws.adjacent_tab_transfer(true), Ok(("w", "third")));
        assert_eq!(held.press(ws, true, cx), Some(["d", "w", "third"].map(String::from)));
    });
}

/// Moves a tab with a key that stays down, then expects its repeats to move nothing and a new press to work.
fn retires(module: &str, name: &str, rex: bool, end: fn(&mut Workspace, &mut Held, &mut Context<Workspace>)) {
    with_key(module, name, rex, move |ws, held, cx| {
        assert_eq!(held.press(ws, false, cx), Some(["s", "w", "d"].map(String::from)));
        assert_eq!(held.press(ws, true, cx), None, "sent again before the first move finished");
        end(ws, held, cx);
        assert!(!ws.tab_transfer_pending() && !ws.is_switching());
        let front = Some([ws.shown_id(), ws.main_tab_id().unwrap()].map(String::from));
        assert_eq!(held.press(ws, true, cx), None, "the held key moved a tab");
        assert_eq!(held.press(ws, true, cx), None, "the held key moved a tab later");
        assert_eq!(held.press(ws, false, cx).map(|[s, tab, _]| [s, tab]), front, "a new press did nothing");
    });
}

#[::core::prelude::v1::test]
fn a_press_during_another_tabs_drag_moves_its_own_tab_afterwards() {
    let name = "a_press_during_another_tabs_drag_moves_its_own_tab_afterwards";
    with_key(module_path!(), name, true, |ws, held, cx| {
        let moved = || Outcome::Moved { source_revision: 6, destination_revision: 11 };
        let refused = || Outcome::Refused("refused".into());
        for (source, tab, outcome) in [("s", "other", refused()), ("third", "t", refused()), ("third", "t", moved())] {
            let scope = ws.tab_transfer_scope().unwrap();
            let sent = ws.queue_tab_transfer(source, tab.into(), ("d".into(), None), Some(scope), false, cx);
            assert!(sent.is_ok() && held.sent() == Some([source, tab, "d"].map(String::from)));
            if matches!(outcome, Outcome::Moved { .. }) {
                ws.choose_switch_target();
            }
            assert_eq!(held.press(ws, false, cx), None, "sent during the drag");
            held.finish(ws, outcome, cx);
            assert_eq!(
                held.press(ws, true, cx),
                Some(["s", "w", "d"].map(String::from)),
                "{source}: the drag ended the press"
            );
            held.finish(ws, refused(), cx);
        }
    });
}

macro_rules! retires {
    ($($test:ident: $end:expr;)+) => {
        mod rex_binding {
            use super::*;
            $(#[::core::prelude::v1::test]
            fn $test() { retires(module_path!(), stringify!($test), true, $end); })+
        }
        mod app_shortcut {
            use super::*;
            $(#[::core::prelude::v1::test]
            fn $test() { retires(module_path!(), stringify!($test), false, $end); })+
        }
    };
}

retires! {
    a_refused_move: |ws, held, cx| held.finish(ws, Outcome::Refused("refused".into()), cx);
    an_unconfirmed_move: |ws, held, cx| held.finish(ws, Outcome::NotConfirmed, cx);
    a_press_that_waited_for_an_unconfirmed_move: |ws, held, cx| {
        assert_eq!(held.press(ws, false, cx), None);
        held.finish(ws, Outcome::NotConfirmed, cx);
    };
    a_move_the_window_does_not_follow: |ws, held, cx| {
        ws.choose_switch_target();
        held.moved(ws, cx);
        returns(ws);
    };
    a_failed_follow: |ws, held, cx| {
        held.moved(ws, cx);
        let (control_id, connection, seq) = (ws.incarnation(), held.ctl.connection(), ws.switches.attempt.unwrap());
        let (target, error, attach_outcome) = (None, Some("refused".into()), None);
        ws.on_msg(Msg::SwitchFailed { control_id, connection, seq, target, error, attach_outcome }, cx);
        returns(ws);
    };
    a_cancelled_follow: |ws, held, cx| {
        held.moved(ws, cx);
        assert!(ws.escape_session_switch(cx));
        returns(ws);
    };
    a_destination_with_only_another_tab: |ws, held, cx| {
        held.moved(ws, cx);
        held.land(ws, &["v"], cx);
    };
    another_tab_in_front_at_landing: |ws, held, cx| {
        held.moved(ws, cx);
        held.land(ws, &["v"], cx);
        ws.on_view(active_view("d", 12, &["w", "v"]));
        assert_eq!(ws.main_tab_id(), Some("w"));
    };
    another_tab_selected_after_landing: |ws, held, cx| {
        held.moved(ws, cx);
        held.land(ws, &["w"], cx);
        ws.on_view(active_view("d", 12, &["v", "w"]));
    };
}
