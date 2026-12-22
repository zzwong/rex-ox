use super::{
    super::drop::{at, drag, draw, release, target},
    *,
};
use gpui_kit::{point, px, size};

fn lab(name: &str, run: impl FnOnce(Handle, &mut VisualTestContext, &mut Lab)) {
    lab_on(module_path!(), name, "s", run);
}

fn sidebar(ws: Handle, cx: &mut VisualTestContext, lab: &Lab, shown: &str, layout: ToolbarLayout) {
    cx.simulate_resize(size(px(1000.), px(700.)));
    ws.update(cx, |ws, _, _| {
        ws.settings.toolbar_layout = layout;
        ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
        ws.sidebar_open = true;
        ws.motion = crate::motion::Style::Off;
        if shown != "s" {
            ws.sidebar_state.cache_view("s", &lab.view("s"));
        }
        load_sessions(ws, if lab.sessions.contains_key("x") { &["s", "x", "d"] } else { &["s", "d"] });
        ws.sidebar_state.cache_view("d", &lab.view("d"));
    })
    .unwrap();
    draw(cx);
    draw(cx);
}

fn drop_only(ws: Handle, cx: &mut VisualTestContext, shown: &str, slot: bool) {
    let shown_tab = at(cx, if shown == "s" { "sidebar-title:w:w" } else { "sidebar-title:w:x1" });
    let heading = at(cx, if shown == "s" { "session-name:s" } else { "session-name:x" });
    let step = shown_tab.y - heading.y;
    let source = at(cx, "session-name:s");
    let from = if shown == "s" { shown_tab } else { point(source.x, source.y + step) };
    let mut to = at(cx, "session-name:d");
    if slot {
        to.y += step * 0.75;
    }
    drag(cx, from, to, 4.);
    let hit = target(ws, cx).expect("missing drop highlight");
    assert_eq!((hit.session.as_str(), hit.before.as_deref()), ("d", slot.then_some("d1")));
    release(cx, to);
}

fn close_and_follow(name: &str, (launch_window, slot): (bool, bool)) {
    lab(name, |ws, cx, lab| {
        sidebar(ws, cx, lab, "s", if slot { ToolbarLayout::Right } else { ToolbarLayout::Left });
        lab.at = Some((At::Asked("session.destroy"), |ws, _, _| {
            assert_eq!(ws.shown_id(), "s");
            assert!(!ws.is_switching(), "followed before the close");
        }));
        if launch_window {
            ws.update(cx, |ws, _, _| launch(ws)).unwrap();
        }
        drop_only(ws, cx, "s", slot);
        lab.settle(ws, cx);
        assert!(lab.at.is_none());
        lab.assert_closed(true, name);
        assert_eq!(lab.sessions["d"].1, if slot { ["w", "d1"] } else { ["d1", "w"] });
        assert_follows(ws, cx, lab);
    });
}

cases! { close_and_follow:
    a_shown_only_tab_dropped_on_a_name_follows_the_close: (false, false);
    a_launched_window_survives_and_follows_a_drop_at_a_slot: (true, true);
}

fn does_not_follow(name: &str, (shown, closed, arrange): (&str, bool, fn(&mut Workspace, &mut Lab))) {
    lab_on(module_path!(), name, shown, |ws, cx, lab| {
        sidebar(ws, cx, lab, shown, ToolbarLayout::Left);
        ws.update(cx, |ws, _, _| arrange(ws, lab)).unwrap();
        drop_only(ws, cx, shown, false);
        lab.settle(ws, cx);
        lab.assert_closed(closed, name);
        if !closed {
            assert!(lab.sessions["s"].1.is_empty());
        }
        if shown != "s" && closed {
            let sent = |method| lab.calls.iter().position(|(sent, _)| sent == method).unwrap();
            assert!(sent("session.attach") < sent("session.transfer_window"));
            assert!(sent("session.transfer_window") < sent("session.detach"));
            assert!(sent("session.detach") < sent("session.list_clients"));
        }
        assert_eq!(lab.sent("session.focus_window"), 0);
        ws.update(cx, |ws, window, _| {
            assert_eq!((ws.shown_id(), ws.main_tab_id()), (shown, (shown == "x").then_some("x1")));
            assert!(ws.surface.focus.is_focused(window));
            assert!(!ws.is_switching() && ws.tab_transfers.handover.is_none());
        })
        .unwrap();
    });
}

cases! { does_not_follow:
    a_shown_only_tab_leaves_an_empty_session_with_keep_session: ("s", false, |ws, _| ws.implicit_end.update(LastTabClosing::KeepSession));
    a_hidden_only_tab_leaves_an_empty_session_with_keep_session: ("x", false, |ws, _| ws.implicit_end.update(LastTabClosing::KeepSession));
    a_hidden_only_tab_closes_its_source_after_detaching: ("x", true, |_, _| {});
    a_detached_pane_keeps_the_shown_session_after_a_drop: ("s", false, |_, lab| lab.detached = true);
    another_client_keeps_the_shown_session_after_a_drop: ("s", false, |_, lab| attach_peer(lab));
    another_client_keeps_a_hidden_source_after_a_drop: ("x", false, |_, lab| attach_peer(lab));
}

fn does_not_close(name: &str, (reply, gone): (&'static str, bool)) {
    lab(name, |ws, cx, lab| {
        sidebar(ws, cx, lab, "s", ToolbarLayout::Left);
        lab.reply = reply;
        if gone {
            lab.at = Some((At::Asked("session.transfer_window"), |_, lab, _| {
                lab.sessions.remove("d");
            }));
        }
        drop_only(ws, cx, "s", false);
        lab.settle(ws, cx);
        lab.assert_closed(false, name);
        ws.update(cx, |ws, _, _| {
            assert_eq!(ws.shown_id(), "s");
            let notice = ws.toast.as_ref().unwrap().text.as_ref();
            if reply == "lost" {
                assert_eq!(notice, NOT_CONFIRMED);
            } else {
                assert!(notice.contains("destination gone"));
            }
        })
        .unwrap();
        assert_eq!(lab.sessions["s"].1.is_empty(), reply == "lost");
    });
}

cases! { does_not_close:
    a_lost_drop_reply_closes_nothing: ("lost", false);
    a_destination_that_closes_before_the_drop_refuses_the_move: ("moved", true);
}

fn closes_after(name: &str, (change, expected): (Change, (&str, &str))) {
    lab(name, |ws, cx, lab| {
        sidebar(ws, cx, lab, "s", ToolbarLayout::Left);
        lab.at = Some((At::Asked("session.destroy"), change));
        drop_only(ws, cx, "s", false);
        lab.settle(ws, cx);
        lab.assert_closed(true, name);
        ws.update(cx, |ws, _, _| assert_eq!((ws.shown_id(), ws.main_tab_id().unwrap()), expected)).unwrap();
    });
}

cases! { closes_after:
    a_choice_during_the_close_wins: (|ws, _, _| ws.switch_to("d".into()), ("d", "d1"));
    a_new_navigation_cancels_the_preference: (|ws, _, _| {
        assert!(ws.tab_transfers.handover.is_some());
        ws.choose_switch_target();
        assert!(ws.tab_transfers.handover.is_none());
    }, ("x", "x1"));
    a_link_loss_cancels_the_preference: (|ws, _, _| ws.tab_transfers.connection_lost(), ("x", "x1"));
    a_gone_destination_uses_the_normal_successor: (|_, lab, _| { lab.sessions.remove("d"); }, ("x", "x1"));
    a_gone_tab_shows_the_session_it_moved_to: (|_, lab, _| { lab.sessions.insert("d", (12, vec!["d1"])); }, ("d", "d1"));
}

fn close_without_confirmation(name: &str, (lost, new_tab): (bool, bool)) {
    lab(name, |ws, cx, lab| {
        sidebar(ws, cx, lab, "s", ToolbarLayout::Left);
        lab.loses_destroy_reply = lost;
        lab.refuses_destroy = !lost;
        drop_only(ws, cx, "s", false);
        lab.settle(ws, cx);
        assert_eq!(lab.sent("session.destroy"), 1);
        assert_eq!(lab.sent("session.focus_window"), 0);
        ws.update(cx, |ws, _, _| {
            assert_eq!(ws.shown_id(), "s");
            assert!(ws.toast.as_ref().unwrap().text.starts_with("session.destroy:"));
            if new_tab {
                ws.on_view(view("s", 8, &["new"]));
                ws.on_view(view("s", 9, &[]));
            }
        })
        .unwrap();
        lab.end(ws, cx);
        lab.settle(ws, cx);
        assert_eq!(lab.sent("session.destroy"), 1);
        if lost && !new_tab {
            assert_follows(ws, cx, lab);
        } else {
            ws.update(cx, |ws, _, _| assert_eq!(ws.shown_id(), "x")).unwrap();
        }
    });
}

cases! { close_without_confirmation:
    a_lost_close_reply_waits_until_the_source_is_known_gone: (true, false);
    a_newer_view_with_tabs_cancels_the_preference: (true, true);
    a_refused_close_cannot_follow_a_later_close: (false, false);
}

fn attaches_to_the_neighbour_once(name: &str, lost: bool) {
    lab(name, |ws, cx, lab| {
        lab.sessions.remove("x");
        sidebar(ws, cx, lab, "s", ToolbarLayout::Left);
        lab.loses_attach_reply = lost;
        if !lost {
            lab.at = Some((At::Asked("session.destroy"), |_, lab, _| {
                lab.sessions.insert("d", (12, vec!["d1"]));
            }));
        }
        drop_only(ws, cx, "s", false);
        lab.settle(ws, cx);
        lab.assert_closed(true, name);
        assert_eq!(lab.sent("session.attach"), 1, "{:?}", lab.calls);
        ws.update(cx, |ws, _, _| {
            assert_eq!(ws.shown_id(), if lost { "s" } else { "d" });
            assert!(!ws.is_switching());
            assert_eq!(ws.toast.as_ref().is_some_and(|toast| toast.danger), lost);
        })
        .unwrap();
    });
}

cases! { attaches_to_the_neighbour_once:
    a_timed_out_handover_attach_is_not_repeated_for_the_neighbour: true;
    a_gone_tab_in_the_neighbour_uses_the_attached_view: false;
}

#[::core::prelude::v1::test]
fn a_confirmed_manual_close_during_the_checks_uses_the_neighbour() {
    lab("a_confirmed_manual_close_during_the_checks_uses_the_neighbour", |ws, cx, lab| {
        sidebar(ws, cx, lab, "s", ToolbarLayout::Left);
        lab.loses_destroy_reply = true;
        lab.at = Some((At::Answered("session.list_blocks"), |ws, lab, _| {
            ws.on_view(lab.view("s"));
            ws.close_session("s", true);
            assert!(ws.ending.contains("s"));
        }));
        drop_only(ws, cx, "s", false);
        lab.settle(ws, cx);
        assert_eq!(lab.sent("session.destroy"), 2, "one automatic and one explicit close");
        ws.update(cx, |ws, _, _| assert_eq!(ws.shown_id(), "x")).unwrap();
    });
}

#[::core::prelude::v1::test]
fn escape_in_place_stage_and_hidden_outside_drops_do_nothing_with_only_one_tab() {
    lab("escape_in_place_stage_and_hidden_outside_drops_do_nothing_with_only_one_tab", |ws, cx, lab| {
        sidebar(ws, cx, lab, "s", ToolbarLayout::Left);
        let from = at(cx, "sidebar-title:w:w");
        let to = at(cx, "session-name:d");
        let own_label = at(cx, "session-name:s");
        let hidden = point(to.x, to.y + (from.y - own_label.y));
        let outside = point(px(-10.), to.y);
        drag(cx, hidden, outside, 4.);
        assert!(ws.update(cx, |ws, _, _| ws.tab_reorder.carrying()).unwrap());
        release(cx, outside);
        for (there, drop_at, escape) in [
            (to, to, true),
            (point(from.x, from.y + px(6.)), from, false),
            (own_label, own_label, false),
            (point(px(500.), to.y), point(px(500.), to.y), false),
        ] {
            drag(cx, from, there, 4.);
            if escape {
                assert!(target(ws, cx).is_some());
                cx.simulate_keystrokes("escape");
            }
            release(cx, drop_at);
            lab.settle(ws, cx);
            ws.update(cx, |ws, _, _| {
                assert_eq!((ws.shown_id(), ws.main_tab_id()), ("s", Some("w")));
                assert!(!ws.tab_move_pending() && !ws.has_presenter_windows());
                assert_eq!(ws.tab_to_show_in_window(Some("w")), Ok("w"));
            })
            .unwrap();
        }
        assert_no_mutation(lab);
    });
}

#[::core::prelude::v1::test]
fn a_shown_only_tab_released_outside_opens_one_presenter() {
    lab("a_shown_only_tab_released_outside_opens_one_presenter", |ws, cx, lab| {
        sidebar(ws, cx, lab, "s", ToolbarLayout::Left);
        ws.update(cx, |ws, _, _| ws.probe_presenter_open(false)).unwrap();
        let from = at(cx, "sidebar-title:w:w");
        let outside = point(px(-10.), from.y);
        drag(cx, from, outside, 4.);
        release(cx, outside);
        lab.settle(ws, cx);
        ws.update(cx, |ws, _, _| {
            assert_eq!(ws.presenter_open_attempts(), 1);
            assert!(ws.presented_tab("w").is_some());
            assert_eq!((ws.shown_id(), ws.shown_tab_order()), ("s", vec!["w"]));
        })
        .unwrap();
        assert_no_mutation(lab);
    });
}

fn assert_no_mutation(lab: &Lab) {
    for method in ["session.transfer_window", "session.move_window", "session.destroy"] {
        assert_eq!(lab.sent(method), 0, "{method}");
    }
}
