use super::*;
use crate::rename;

const ICON: f32 = 19.;
const TITLE: f32 = 50.;
const PANES: [(&str, &str); 2] = [("source", "target"), ("target", "source")];

fn on_header(ws: WindowHandle<Workspace>, cx: &App, block: &str, x: f32) -> Point<Pixels> {
    ws.read(cx).unwrap().painted_bounds(block).unwrap().origin + at(x, crate::header::HEADER / 2.)
}

fn empty_header(ws: WindowHandle<Workspace>, cx: &App, block: &str) -> Point<Pixels> {
    let width = ws.read(cx).unwrap().painted_bounds(block).unwrap().size.width;
    on_header(ws, cx, block, width.as_f32() - 132.)
}

fn use_sidebar(ws: WindowHandle<Workspace>, cx: &mut App, layout: ToolbarLayout) {
    ws.update(cx, |ws, _, _| {
        ws.settings.toolbar_layout = layout;
        ws.sidebar_open = true;
        ws.motion = crate::motion::Style::Off;
    })
    .unwrap();
    draw(ws, cx);
}

fn dragged(ws: WindowHandle<Workspace>, cx: &App) -> Option<(String, bool)> {
    match &ws.read(cx).unwrap().surface.drag {
        Some(Drag::Tiled(c)) => Some((c.source.clone(), c.started)),
        _ => None,
    }
}

#[test]
fn the_icon_drags_focused_and_unfocused_panes() {
    drag_from("title::the_icon_drags_focused_and_unfocused_panes", ICON, ToolbarLayout::Above);
}

#[test]
fn the_title_drags_focused_and_unfocused_panes() {
    drag_from("title::the_title_drags_focused_and_unfocused_panes", TITLE, ToolbarLayout::Left);
}

fn drag_from(name: &str, x: f32, layout: ToolbarLayout) {
    with_drag_stage(name, move |ws, cx, rx, _, _| {
        use_sidebar(ws, cx, layout);
        for (block, other) in PANES {
            let press = on_header(ws, cx, block, x);
            let tile = ws.read(cx).unwrap().painted_bounds(other).unwrap();
            let edge = point(tile.left() + px(5.), tile.center().y);
            if block == "target" {
                input(ws, cx, [down(press), up(press)]);
            }
            input(ws, cx, [down(press)]);
            assert_eq!(dragged(ws, cx), Some((block.into(), false)), "{block} at {x}");
            input(ws, cx, [motion(edge, Some(MouseButton::Left))]);
            let state = ws.read(cx).unwrap();
            assert!(state.surface.header_press.is_none(), "the press must not move the window");
            assert_eq!(state.chosen_pane(), Some("target"));
            input(ws, cx, [up(edge)]);
            assert_eq!(ws.read(cx).unwrap().chosen_pane(), Some("target"));
            let Ok(Ordered::PaneDrop(job)) = rx.try_recv() else { panic!("{block} at {x}: no drop") };
            assert_eq!(job.test_split(), Some(("horizontal", "before")));
            assert!(rx.try_recv().is_err());
        }
    });
}

#[test]
fn a_click_on_the_pill_focuses_and_a_double_click_renames() {
    with_drag_stage("title::a_click_on_the_pill_focuses_and_a_double_click_renames", |ws, cx, rx, _, _| {
        for (block, _) in PANES {
            for x in [ICON, TITLE] {
                ws.update(cx, |ws, window, cx| {
                    ws.local_pane_focus = None;
                    ws.command_in(crate::workspace::Command::Leader, window, cx);
                    assert!(ws.leader.is_some());
                })
                .unwrap();
                let press = on_header(ws, cx, block, x);
                input(ws, cx, [down(press)]);
                assert_eq!(ws.read(cx).unwrap().chosen_pane(), Some("target"));
                assert!(ws.read(cx).unwrap().leader.is_none(), "the press must settle the leader");
                input(ws, cx, [up(press)]);
                let state = ws.read(cx).unwrap();
                assert_eq!(state.chosen_pane(), Some(block));
                assert!(state.rename.is_none(), "a single click must not rename");
                input(ws, cx, [down(press)]);
                assert!(ws.read(cx).unwrap().rename.is_none(), "the second press may still start a drag");
                input(ws, cx, [up(press)]);
                draw(ws, cx);
                let field = ws.read(cx).unwrap().rename.as_ref().expect("the double click must open the field");
                assert_eq!(field.target, rename::Target::Pane(block.into()));
                let input = field.input.clone();
                cx.update_window(ws.into(), |_, window, cx| {
                    use gpui_kit::Focusable as _;
                    assert!(input.read(cx).focus_handle(cx).is_focused(window));
                    assert!(window.dispatch_keystroke(Keystroke::parse("z").unwrap(), cx));
                })
                .unwrap();
                assert_eq!(input.read(cx).value().as_ref(), "z");
                ws.update(cx, |ws, _, _| ws.rename = None).unwrap();
                while let Ok(job) = rx.try_recv() {
                    assert!(!matches!(job, Ordered::PaneDrop(_)));
                }
            }
        }
    });
}

#[test]
fn a_cancelled_title_press_does_not_count_toward_rename() {
    with_drag_stage("title::a_cancelled_title_press_does_not_count_toward_rename", |ws, cx, rx, _, _| {
        let press = on_header(ws, cx, "target", TITLE);
        let over = ws.read(cx).unwrap().painted_bounds("source").unwrap().center();
        for (moved, escape, prior_click) in [(true, true, false), (false, true, true), (false, false, false)] {
            ws.update(cx, |ws, _, _| ws.surface.last_click = None).unwrap();
            if prior_click {
                input(ws, cx, [down(press), up(press)]);
            }
            input(ws, cx, [down(press)]);
            if moved {
                input(ws, cx, [motion(over, Some(MouseButton::Left))]);
                assert_eq!(dragged(ws, cx), Some(("target".into(), true)));
            }
            if escape {
                dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
                assert_eq!(dragged(ws, cx), None);
            }
            input(ws, cx, [up(if escape && !moved { press } else { press + at(15., 0.) })]);
            assert!(rx.try_recv().is_err());
            input(ws, cx, [down(press)]);
            assert!(ws.read(cx).unwrap().rename.is_none());
            assert_eq!(dragged(ws, cx), Some(("target".into(), false)));
            input(ws, cx, [up(press)]);
            assert!(ws.read(cx).unwrap().rename.is_none(), "the cancelled press must not count as a click");
            assert!(rx.try_recv().is_err());
        }
    });
}

#[test]
fn focused_cross_tab_drop_guards_keys_until_the_corrected_view() {
    use crate::workspace::{Msg, tests::drag_resize::request_method};
    use rex_core::input::TerminalInput;

    with_drag_app(
        "title::focused_cross_tab_drop_guards_keys_until_the_corrected_view",
        Some(json!(["target", "source"].map(|id| json!({"block_id":id,"flavor":"fixture.placeholder"})))),
        |ws, app, rx, _, _, (rt, peer)| {
            let (ctl, initial) = app.update(|cx| {
                let (ctl, initial) = ws
                    .update(cx, |ws, window, cx| {
                        let mut view = with_other_tab(ws, "w");
                        for (i, block) in ["target", "source"].into_iter().enumerate() {
                            crate::workspace::tests::seed_test_terminal_follower(ws, block);
                            view["windows"][0]["layers"][0]["blocks"][i]["flavor"] =
                                json!("com.superlogical.terminal.shell");
                        }
                        ws.theme_delivery.suspend();
                        crate::workspace::tests::show_test_snapshot(ws, view.clone());
                        let ctl = ws.installed_control().unwrap().clone();
                        ws.input = Some(TerminalInput::new(ctl.clone(), ws.rt.clone(), |_| {}));
                        ws.surface.focus.focus(window, cx);
                        (ctl, view)
                    })
                    .unwrap();
                draw(ws, cx);
                let state = ws.read(cx).unwrap();
                assert_eq!(state.chosen_pane(), Some("target"));
                let tab = (0..800)
                    .map(|x| at(x as f32, state.surface.stage_area.top().as_f32() - 19.))
                    .find(|&at| state.pane_drop_strip_hit(at) == Some(PaneDropStripHit::Tab("other".into())))
                    .unwrap();
                let title = on_header(ws, cx, "target", TITLE);
                input(ws, cx, [down(title), motion(tab, Some(MouseButton::Left)), up(tab)]);
                (ctl, initial)
            });
            let Ordered::PaneDrop(job) = rx.try_recv().unwrap() else { panic!("expected a pane drop") };
            let (tx, mut results) = tokio::sync::mpsc::unbounded_channel();
            let worker_ctl = ctl.clone();
            rt.spawn(async move { job.run(&worker_ctl, &tx, 12).await });
            let apply =
                |app: &mut TestApp, msg: Msg| app.update(|cx| ws.update(cx, |ws, _, cx| ws.on_msg(msg, cx)).unwrap());
            let mut receive = || {
                rt.block_on(async {
                    tokio::time::timeout(Duration::from_secs(5), results.recv()).await.unwrap().unwrap()
                })
            };
            let press = |app: &mut TestApp, key| app.update(|cx| dispatch_key(ws, cx, Keystroke::parse(key).unwrap()));
            let mut view = initial.clone();
            view["revision"] = json!(3);
            view["active_window_id"] = json!("other");
            view["windows"][0]["focused_block_id"] = json!("source");
            view["windows"][0]["layers"][0]["layout"] = json!({"block_id":"source"});
            let moved = view["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().remove(0);
            view["windows"][1]["layers"][0]["blocks"].as_array_mut().unwrap().push(moved);
            view["windows"][1]["focused_block_id"] = json!("target");
            let mut unexpected = Vec::new();
            let mut answer_after_key = |peer: &mut TestPeer, method, key, payload, app: &mut TestApp| {
                let waiting = rt.block_on(request_method(peer, method));
                press(app, key);
                ctl.send("fixture.barrier", json!({}));
                rt.block_on(async {
                    loop {
                        let request = next_request(peer).await;
                        if request["method"] == "fixture.barrier" {
                            break;
                        }
                        unexpected.push(request);
                    }
                    reply(peer, waiting["id"].clone(), payload).await;
                });
                waiting
            };
            answer_after_key(peer, "session.view", "f17", initial, app);
            apply(app, receive());
            answer_after_key(peer, "session.move_block", "f18", json!({}), app);
            answer_after_key(peer, "session.view", "f19", view.clone(), app);
            let correction = answer_after_key(peer, "session.focus_block", "f20", json!({}), app);
            assert_eq!(correction["payload"]["block_id"], "source");
            view["revision"] = json!(4);
            view["active_window_id"] = json!("w");
            answer_after_key(peer, "session.view", "f21", view.clone(), app);
            assert!(
                unexpected.is_empty(),
                "input while the peer's focus can differ from the shown pane: {unexpected:?}"
            );
            apply(app, receive());
            app.update(|cx| {
                ws.update(cx, |ws, _, _| ws.on_view(view)).unwrap();
                assert_eq!(ws.read(cx).unwrap().chosen_pane(), Some("source"));
                draw(ws, cx);
                cx.update_window(ws.into(), |_, w, cx| {
                    w.simulate_next_frame(cx);
                    w.simulate_next_frame(cx);
                })
                .unwrap();
            });
            press(app, "f22");
            let payload = &rt.block_on(request_method(peer, "client.key"))["payload"];
            assert_eq!((payload["key"]["key"].as_str(), payload.get("block_id")), (Some("f22"), None));
            assert!(rx.try_recv().is_err(), "ambiguous keys must not queue for later");
        },
    );
}

#[test]
fn empty_header_space_buttons_and_right_click_do_not_start_a_pane_drag() {
    with_drag_stage("title::empty_header_space_buttons_and_right_click_do_not_start_a_pane_drag", |ws, cx, _, _, _| {
        use_sidebar(ws, cx, ToolbarLayout::Left);
        for (block, _) in PANES {
            let empty = empty_header(ws, cx, block);
            input(ws, cx, [down(empty)]);
            assert_eq!(ws.read(cx).unwrap().surface.header_press, Some(empty), "a drag here moves the window");
            assert_eq!(dragged(ws, cx), None);
            input(ws, cx, [up(empty)]);

            let button = empty + at(21., 0.);
            assert!(ws.read(cx).unwrap().button_at(button).is_some());
            input(ws, cx, [down(button)]);
            assert!(
                matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::HeaderButton { block: b, .. }) if b == block)
            );
            input(ws, cx, [up(empty)]);

            let PlatformInput::MouseDown(mut right) = down(on_header(ws, cx, block, TITLE)) else { unreachable!() };
            right.button = MouseButton::Right;
            input(ws, cx, [PlatformInput::MouseDown(right)]);
            ws.update(cx, |ws, _, _| {
                assert!(ws.surface.drag.is_none());
                assert!(ws.surface.menu.take().is_some());
            })
            .unwrap();
            draw(ws, cx);
        }
    });
}

#[test]
fn find_blocks_the_pill_but_only_empty_header_space_grips_the_window() {
    with_drag_stage("title::find_blocks_the_pill_but_only_empty_header_space_grips_the_window", |ws, cx, _, _, _| {
        ws.update(cx, |ws, _, _| {
            crate::workspace::tests::install_test_mirror(
                ws,
                "target",
                rex_core::pane::Pane::for_terminal(ghostty_vt::Terminal::new(Default::default()).unwrap()).unwrap(),
            );
        })
        .unwrap();
        for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
            use_sidebar(ws, cx, layout);
            let empty = empty_header(ws, cx, "target");
            for position in [on_header(ws, cx, "target", TITLE), on_header(ws, cx, "target", ICON), empty] {
                ws.update(cx, |ws, w, cx| ws.open_find(w, cx)).unwrap();
                input(ws, cx, [motion(position, None)]);
                draw(ws, cx);
                let state = ws.read(cx).unwrap();
                assert!(state.surface.find.is_some() && state.surface.drag_pill.is_none());
                input(ws, cx, [down(position)]);
                let state = ws.read(cx).unwrap();
                assert!(state.surface.find.is_none());
                assert_eq!(state.surface.header_press, (position == empty).then_some(empty), "{layout:?}");
                assert_eq!(dragged(ws, cx), None);
                input(ws, cx, [up(position)]);
                ws.update(cx, |ws, _, _| ws.surface.last_click = None).unwrap();
            }
        }
    });
}

#[test]
fn an_outside_press_dismisses_program_resume_and_arms_the_pill() {
    with_drag_app(
        "title::an_outside_press_dismisses_program_resume_and_arms_the_pill",
        Some(json!([{"block_id":"target","flavor":"com.superlogical.terminal.shell"},{"block_id":"source"}])),
        |ws, app, _, _, _, _| {
            app.update(|cx| {
                use_sidebar(ws, cx, ToolbarLayout::Left);
                ws.update(cx, |ws, window, cx| ws.open_resume_card(window, cx)).unwrap();
                let title = on_header(ws, cx, "target", TITLE);
                draw(ws, cx);
                input(ws, cx, [motion(title, None)]);
                draw(ws, cx);
                assert!(ws.read(cx).unwrap().resume_card.is_some());
                assert!(ws.read(cx).unwrap().surface.drag_pill.is_none());
                input(ws, cx, [down(title)]);
                let state = ws.read(cx).unwrap();
                assert!(state.resume_card.is_none() && state.surface.header_press.is_none());
                assert_eq!(dragged(ws, cx), Some(("target".into(), false)));
            })
        },
    );
}

#[test]
fn a_closing_hover_header_does_not_capture_the_first_terminal_row() {
    with_drag_stage("title::a_closing_hover_header_does_not_capture_the_first_terminal_row", |ws, cx, _, _, _| {
        let title = on_header(ws, cx, "target", TITLE) - at(0., 8.);
        ws.update(cx, |ws, window, _| {
            ws.settings.pane_headers = HeaderMode::Hover;
            let mut closing = crate::motion::Spring::new(0.01, crate::motion::Feel::Quick);
            closing.set(0.);
            ws.surface.header_shown.insert("target".into(), closing);
            let tile = ws.painted_bounds("target").unwrap();
            assert!(ws.painted_tiled_bar("target", tile).unwrap().contains(&title));
            assert!(ws.tiled_drag_handle_at(title, window, |_| true).is_none());
        })
        .unwrap();
        input(ws, cx, [motion(title, None), down(title)]);
        assert_eq!(dragged(ws, cx), None);
    });
}

#[test]
fn compact_resting_titles_match_main_and_hits_follow_the_painted_frame() {
    with_drag_stage("title::compact_resting_titles_match_main_and_hits_follow_the_painted_frame", |ws, cx, _, _, _| {
        ws.update(cx, |ws, _, _| {
            ws.motion = crate::motion::Style::Off;
            ws.settings.focus_follows_mouse = false;
        })
        .unwrap();
        for (width, label, host) in
            [(160., "sleep ~", None), (173., "sleep ~", None), (173., "sh", Some("fixture-host"))]
        {
            ws.update(cx, |ws, _, _| {
                let usable =
                    ws.painted_bounds("target").unwrap().size.width + ws.painted_bounds("source").unwrap().size.width;
                let mut view = ws.snapshot().raw().clone();
                view["revision"] = json!(ws.snapshot().revision() + 1);
                let layer = &mut view["windows"][0]["layers"][0];
                layer["blocks"][1]["title"] = json!(label);
                layer["blocks"][1]["host"] = json!(host);
                let split = &mut layer["layout"]["split"];
                split["before"] = json!({"block_id":"source"});
                split["after"] = json!({"block_id":"target"});
                split["ratio"] = json!(width / usable.as_f32());
                ws.surface.pointer = None;
                ws.on_view(view);
            })
            .unwrap();
            draw(ws, cx);
            let (last_letter, beyond_pill) = ws
                .update(cx, |ws, window, _| {
                    let tile = ws.painted_bounds("source").unwrap();
                    assert_eq!(tile.size.width, px(width));
                    assert_eq!(ws.stage_focused_block(), Some("target"));
                    assert_eq!(ws.pane_host_label("source").is_some(), host.is_some());
                    let end = ws.test_main_resting_title_end("source", tile, window);
                    assert_eq!(ws.test_painted_title_end("source"), Some(end), "{width}px, {host:?}");
                    let y = tile.top() + px(crate::header::HEADER / 2.);
                    let pill = ws.surface.painted_drag_pills["source"];
                    (point(end - px(0.5), y), point(pill.right() + px(0.5), y))
                })
                .unwrap();
            input(ws, cx, [down(last_letter)]);
            assert_eq!(dragged(ws, cx), Some(("source".into(), false)));
            dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
            input(ws, cx, [up(last_letter)]);
            ws.update(cx, |ws, window, _| {
                assert!(ws.tiled_drag_handle_at(beyond_pill, window, |_| true).is_none());
            })
            .unwrap();
            let icon = on_header(ws, cx, "source", ICON);
            input(ws, cx, [motion(icon, None)]);
            draw(ws, cx);
            ws.update(cx, |ws, window, _| {
                assert!(ws.tiled_drag_handle_at(last_letter, window, |_| true).is_none());
                if width == 173. && host.is_none() {
                    let hit = ws.surface.painted_drag_pills["source"];
                    assert_eq!(hit.size.width, px(24.));
                    let clip = Bounds::new(at(0., 0.), window.viewport_size());
                    let nodes = ws.pane_header_nodes(&ws.surface.painted, at(0., 0.), Some(icon), clip, window);
                    let node =
                        nodes.iter().find(|n| n.node.value() == Some(label)).expect("the icon needs its full title");
                    let bounds = node.node.bounds().unwrap();
                    assert!(bounds.x0 >= f64::from(hit.left().as_f32() * window.scale_factor()));
                    assert!(bounds.x1 <= f64::from(hit.right().as_f32() * window.scale_factor()));
                }
            })
            .unwrap();
        }
    });
}

#[test]
fn the_painted_pill_settles_with_the_pointer_at_rest() {
    use crate::motion::Style;
    with_drag_stage("title::the_painted_pill_settles_with_the_pointer_at_rest", |ws, cx, _, _, _| {
        for (style, x) in [(Style::Off, ICON), (Style::Snappy, TITLE)] {
            ws.update(cx, |ws, _, _| ws.motion = style).unwrap();
            let hover = on_header(ws, cx, "target", x);
            input(ws, cx, [motion(hover, None)]);
            draw(ws, cx);
            let check = |cx: &mut App, settled| {
                ws.update(cx, |ws, window, _| {
                    let (block, fade) = ws.surface.drag_pill.as_ref().expect("no pill");
                    assert_eq!(block, "target");
                    assert_eq!(fade.settled(), settled);
                    let wash = crate::theme::alpha(ws.theme.text, 0.08 * fade.value());
                    let p = hover.scale(window.scale_factor());
                    assert!(
                        window
                            .painted_quads()
                            .iter()
                            .any(|q| q.bounds.contains(&p) && q.background.as_solid() == Some(wash))
                    );
                })
                .unwrap()
            };
            check(cx, style == Style::Off);
            if style != Style::Off {
                std::thread::sleep(Duration::from_millis(70));
                draw(ws, cx);
                check(cx, true);
            }
            input(ws, cx, [motion(empty_header(ws, cx, "target"), None)]);
            draw(ws, cx);
            assert!(ws.read(cx).unwrap().surface.drag_pill.is_none());
        }
    });
}
