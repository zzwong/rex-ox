use super::*;
use crate::settings::ToolbarBehavior;
use crate::workspace::{
    last_window_quits,
    tests::{test_workspace_child, with_test_clipboard_workspace},
    workspace_windows,
};
use gpui_kit::{TestApp, px, size};
use std::fs;

type Handle = WindowHandle<Workspace>;

fn fixture(name: &str, test: impl FnOnce(Handle, &mut TestApp)) {
    with_test_clipboard_workspace(module_path!(), name, |main, app| {
        // The UI can map and close windows without polling the network runtime.
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        app.update(|cx| {
            install(rt.handle(), "unix:///fixture/no-server.sock".into(), cx);
            cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
        });
        app.run_until_parked();
        test(main, app);
    });
}

fn owner(app: &mut TestApp) -> Option<Handle> {
    app.update(|cx| cx.global::<Controller>().handle())
}

impl InitialFocus {
    pub(crate) fn for_test(cx: &App) -> Self {
        let controller = cx.global::<Controller>();
        assert!(matches!(controller.phase, Phase::Shown { active: false }));
        Self { handle: controller.handle().unwrap(), generation: controller.generation }
    }
}

fn toggle_from(source: Handle, app: &mut TestApp) {
    app.update(|cx| {
        source.update(cx, |ws, window, cx| ws.command_in(Command::ToggleQuickTerminal, window, cx)).unwrap()
    });
    app.run_until_parked();
}

fn focus(handle: Handle, app: &mut TestApp) {
    app.update(|cx| handle.update(cx, |_, w, _| w.activate_window()).unwrap());
    app.run_until_parked();
}

#[test]
fn idle_wait_requires_a_hidden_quick_terminal_without_an_owner() {
    use crate::updates::{
        idle,
        restart::{Blocked, Restart},
    };
    fixture("idle_wait_requires_a_hidden_quick_terminal_without_an_owner", |main, app| {
        app.update(|cx| {
            Restart::default().install(true, cx);
            idle::install(cx);
            for phase in [
                Phase::Opening { source: None, checking: true, activation: None },
                Phase::Shown { active: false },
                Phase::Shown { active: true },
                Phase::Closing,
            ] {
                cx.global_mut::<Controller>().phase = phase;
                assert_eq!(idle::blocker("Wayland", cx), Some(Blocked::Quick.reason()));
            }
            cx.global_mut::<Controller>().phase = Phase::Hidden;
            assert_ne!(idle::blocker("Wayland", cx), Some(Blocked::Quick.reason()));
        });
        toggle_from(main, app);
        app.update(|cx| {
            let controller = cx.global_mut::<Controller>();
            assert!(controller.owner.is_some());
            controller.phase = Phase::Hidden;
            assert_eq!(idle::blocker("Wayland", cx), Some(Blocked::Quick.reason()));
        });
    });
}

#[test]
fn double_press_maps_one_window_and_inactive_toggle_requests_focus() {
    fixture("double_press_maps_one_window_and_inactive_toggle_requests_focus", |main, app| {
        app.update(|cx| {
            main.update(cx, |ws, w, cx| {
                ws.command_in(Command::ToggleQuickTerminal, w, cx);
                ws.command_in(Command::ToggleQuickTerminal, w, cx);
            })
            .unwrap()
        });
        app.run_until_parked();
        let quick = owner(app).unwrap();
        app.update(|cx| {
            assert_eq!(workspace_windows(cx).len(), 2);
            assert!(quick.read(cx).unwrap().is_quick_terminal());
            assert!(!last_window_quits(cx));
        });
        focus(quick, app);
        focus(main, app);
        app.advance_clock(BLUR - Duration::from_millis(1));
        toggle_from(main, app);
        app.advance_clock(BLUR);
        assert_eq!(owner(app), Some(quick));
        assert_eq!(app.update(|cx| quick.is_active(cx)), Some(true));
        toggle_from(quick, app);
        assert_eq!(owner(app), None);
        assert!(app.update(|cx| last_window_quits(cx)));
    });
}

#[test]
fn quick_stage_has_equal_gutters_without_a_toolbar() {
    use crate::settings::{PaneStyle, ToolbarLayout};
    use gpui_kit::AppContext as _;
    fixture("quick_stage_has_equal_gutters_without_a_toolbar", |main, app| {
        toggle_from(main, app);
        let quick = owner(app).unwrap();
        for layout in [ToolbarLayout::Above, ToolbarLayout::Below, ToolbarLayout::Left, ToolbarLayout::Right] {
            for style in [PaneStyle::Comfortable, PaneStyle::Compact] {
                app.update(|cx| {
                    quick
                        .update(cx, |ws, _, cx| {
                            ws.settings.toolbar_layout = layout;
                            ws.settings.pane_style = style;
                            cx.notify();
                        })
                        .unwrap();
                });
                app.run_until_parked();
                app.update(|cx| {
                    let frame =
                        cx.update_window(quick.into(), |_, window, _| crate::chrome::visible_frame(window)).unwrap();
                    let ws = quick.read(cx).unwrap();
                    assert_eq!(ws.surface.stage_area, frame.inset(px(ws.gap())), "{layout:?} {style:?}");
                });
            }
        }
    });
}

#[test]
fn quick_toolbar_reserves_one_top_row_only_in_the_quick_window() {
    fixture("quick_toolbar_reserves_one_top_row_only_in_the_quick_window", |main, app| {
        toggle_from(main, app);
        let quick = owner(app).unwrap();
        let area = |view: Handle, app: &mut TestApp| app.update(|cx| view.read(cx).unwrap().surface.stage_area);
        let normal = area(main, app);
        let compact = area(quick, app);
        for behavior in [ToolbarBehavior::AlwaysShow, ToolbarBehavior::ShowOnHover, ToolbarBehavior::Hidden] {
            app.update(|cx| {
                for view in [main, quick] {
                    view.update(cx, |ws, _, cx| {
                        ws.settings.quick_terminal_toolbar = behavior;
                        cx.notify();
                    })
                    .unwrap();
                }
            });
            app.run_until_parked();
            let mut expected = compact;
            if behavior == ToolbarBehavior::AlwaysShow {
                expected.origin.y += px(crate::chrome::TITLE_H);
                expected.size.height -= px(crate::chrome::TITLE_H);
            }
            assert_eq!(area(quick, app), expected);
            assert_eq!(area(main, app), normal);
        }
    });
}

#[test]
fn quick_toolbar_tracks_the_top_edge_without_reflow_and_lingers_after_exit() {
    use crate::{settings::ToolbarLayout, toolbar::TOOLBAR_LINGER};
    use gpui_kit::{AppContext as _, MouseExitEvent, MouseMoveEvent, PlatformInput, point};

    fixture("quick_toolbar_tracks_the_top_edge_without_reflow_and_lingers_after_exit", |main, app| {
        toggle_from(main, app);
        let quick = owner(app).unwrap();
        focus(quick, app);
        let area = app.update(|cx| {
            quick
                .update(cx, |ws, window, cx| {
                    let mut next = ws.settings.clone();
                    next.toolbar_layout = ToolbarLayout::Below;
                    next.toolbar_behavior = ToolbarBehavior::Hidden;
                    next.quick_terminal_toolbar = ToolbarBehavior::ShowOnHover;
                    ws.apply_settings_from_window(next, window, cx);
                    ws.motion = crate::motion::Style::Off;
                    ws.surface.stage_area
                })
                .unwrap()
        });
        app.run_until_parked();
        let pointer = |app: &mut TestApp, y: Option<f32>| {
            app.update(|cx| {
                cx.update_window(quick.into(), |_, window, cx| {
                    let frame = crate::chrome::visible_frame(window);
                    let position = point(frame.center().x, frame.top() + px(y.unwrap_or(-1.)));
                    let event = match y {
                        Some(_) => PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: None,
                            modifiers: Default::default(),
                        }),
                        None => PlatformInput::MouseExited(MouseExitEvent {
                            position,
                            pressed_button: None,
                            modifiers: Default::default(),
                        }),
                    };
                    window.dispatch_event(event, cx);
                })
                .unwrap()
            });
            app.run_until_parked();
        };
        let check = |app: &mut TestApp, shown: bool| {
            app.update(|cx| {
                quick
                    .update(cx, |ws, window, _| {
                        let frame = crate::chrome::visible_frame(window);
                        let inside = point(frame.center().x, frame.top() + px(20.));
                        assert_eq!(ws.over_folding_toolbar(inside, window), shown);
                        assert!(!ws.over_folding_toolbar(inside + point(px(0.), px(24.)), window));
                        assert_eq!(ws.surface.stage_area, area);
                    })
                    .unwrap()
            });
        };
        pointer(app, Some(80.));
        check(app, false);
        pointer(app, Some(8.));
        check(app, true);
        pointer(app, Some(28.));
        app.advance_clock(TOOLBAR_LINGER * 2);
        check(app, true);
        pointer(app, None);
        app.advance_clock(TOOLBAR_LINGER / 2);
        check(app, true);
        pointer(app, Some(21.));
        app.advance_clock(TOOLBAR_LINGER);
        check(app, true);
        pointer(app, Some(80.));
        app.advance_clock(TOOLBAR_LINGER * 2);
        check(app, false);
        pointer(app, Some(8.));
        pointer(app, None);
        app.advance_clock(TOOLBAR_LINGER * 2);
        check(app, false);
    });
}

fn visual_fixture(name: &str, test: impl FnOnce(Handle, &mut gpui_kit::VisualTestContext)) {
    crate::workspace::tests::with_test_native_input_workspace(module_path!(), name, |main, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        cx.cx.update(|cx| {
            install(rt.handle(), "unix:///fixture/no-server.sock".into(), cx);
            cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
        });
        cx.run_until_parked();
        test(main, cx);
    });
}

#[test]
fn quick_toolbar_hover_edge_matches_client_frame_and_receding_bar() {
    use crate::{
        chrome::{TITLE_H, WINDOW_BORDER, content_frame, visible_frame},
        motion::Style,
        toolbar::TOOLBAR_LINGER,
    };
    use gpui_kit::{AppContext as _, Decorations, MouseMoveEvent, PlatformInput, VisualTestContext, point};

    visual_fixture("quick_toolbar_hover_edge_matches_client_frame_and_receding_bar", |main, cx| {
        cx.cx.update(|cx| {
            main.update(cx, |ws, w, cx| ws.command_in(Command::ToggleQuickTerminal, w, cx)).unwrap();
        });
        cx.run_until_parked();
        let quick = cx.cx.update(|cx| cx.global::<Controller>().handle()).unwrap();
        cx.simulate_window_decorations_change(quick.into(), Decorations::Client { tiling: Default::default() });
        cx.cx.update(|cx| {
            quick
                .update(cx, |ws, window, cx| {
                    window.activate_window();
                    let mut next = ws.settings.clone();
                    next.quick_terminal_toolbar = ToolbarBehavior::ShowOnHover;
                    ws.apply_settings_from_window(next, window, cx);
                    ws.motion = Style::Off;
                })
                .unwrap();
        });
        cx.run_until_parked();

        let (frame, content) = cx.cx.update(|cx| {
            cx.update_window(quick.into(), |_, window, _| (visible_frame(window), content_frame(window))).unwrap()
        });
        assert_eq!(content.top(), frame.top() + px(WINDOW_BORDER));

        let move_to = |cx: &mut VisualTestContext, position| {
            cx.cx.update(|cx| {
                cx.update_window(quick.into(), |_, window, cx| {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: None,
                            modifiers: Default::default(),
                        }),
                        cx,
                    );
                })
                .unwrap();
            });
            cx.run_until_parked();
        };

        let x = frame.center().x;
        let just_inside = point(x, content.top() + px(TITLE_H - 0.5));
        let just_outside = point(x, content.top() + px(TITLE_H + 0.5));

        // The shadow outside the visible frame does not open the bar, while the top border does.
        move_to(cx, point(x, frame.top() - px(0.5)));
        assert_eq!(cx.cx.update(|cx| quick.read(cx).unwrap().toolbar.reveal.value()), 0.0);
        move_to(cx, point(x, frame.top()));
        assert_eq!(cx.cx.update(|cx| quick.read(cx).unwrap().toolbar.reveal.value()), 1.0);

        // Hover tracking and stage hit testing agree across the bottom pixel of the bar.
        move_to(cx, just_inside);
        cx.cx.background_executor.advance_clock(TOOLBAR_LINGER * 2);
        cx.run_until_parked();
        cx.cx.update(|cx| {
            quick
                .update(cx, |ws, window, _| {
                    assert_eq!(ws.toolbar.reveal.value(), 1.0);
                    assert!(ws.over_folding_toolbar(just_inside, window));
                    assert!(!ws.over_folding_toolbar(just_outside, window));
                })
                .unwrap();
        });

        move_to(cx, just_outside);
        cx.cx.background_executor.advance_clock(TOOLBAR_LINGER * 2);
        cx.run_until_parked();
        cx.cx.update(|cx| {
            quick
                .update(cx, |ws, window, _| {
                    assert_eq!(ws.toolbar.reveal.value(), 0.0);
                    assert!(!ws.over_folding_toolbar(just_inside, window));
                    assert!(!ws.over_folding_toolbar(just_outside, window));
                })
                .unwrap();
        });

        // While the bar is receding, hovering below its visible edge does not reopen it.
        cx.cx.update(|cx| {
            quick
                .update(cx, |ws, window, cx| {
                    ws.motion = Style::Snappy;
                    ws.toolbar.left_at = None;
                    ws.toolbar.reveal.snap(0.6);
                    ws.toolbar.reveal.set(0.0);
                    ws.toolbar_pointer_at(point(x, content.top() + px(TITLE_H * 0.6 + 2.0)), window, cx);
                    assert_eq!(ws.toolbar_reveal_target(window, cx), 0.0);
                    ws.toolbar_pointer_at(point(x, content.top() + px(TITLE_H * 0.6 - 2.0)), window, cx);
                    assert_eq!(ws.toolbar_reveal_target(window, cx), 1.0);
                })
                .unwrap();
        });
    });
}

#[test]
fn quick_toolbar_backdrop_follows_client_frame_corners() {
    use crate::{
        chrome::{TITLE_H, content_frame, frame_content_radii},
        motion::Style,
        theme::color,
    };
    use gpui_kit::{AppContext as _, Corners, Decorations, ScaledPixels, VisualTestContext, point};

    visual_fixture("quick_toolbar_backdrop_follows_client_frame_corners", |main, cx| {
        cx.cx.update(|cx| {
            main.update(cx, |ws, w, cx| ws.command_in(Command::ToggleQuickTerminal, w, cx)).unwrap();
        });
        cx.run_until_parked();
        let quick = cx.cx.update(|cx| cx.global::<Controller>().handle()).unwrap();
        let decorations = Decorations::Client { tiling: Default::default() };
        cx.simulate_window_decorations_change(quick.into(), decorations);
        cx.cx.update(|cx| {
            quick
                .update(cx, |ws, window, cx| {
                    let mut next = ws.settings.clone();
                    next.quick_terminal_opacity = Some(0.8);
                    next.quick_terminal_toolbar = ToolbarBehavior::ShowOnHover;
                    ws.apply_settings_from_window(next, window, cx);
                    ws.high_contrast = true;
                    ws.motion = Style::Snappy;
                })
                .unwrap();
        });
        let expected = frame_content_radii(decorations);
        let assert_top_corners = |cx: &mut VisualTestContext, min_mask_h: f32, max_mask_h: f32| {
            cx.cx.update(|cx| {
                let fill = color(quick.read(cx).unwrap().interface_theme().chrome);
                cx.update_window(quick.into(), |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                    let scale = window.scale_factor();
                    let content = content_frame(window).scale(scale);
                    let full_h = px(TITLE_H).scale(scale);
                    let radii = Corners {
                        top_left: expected.top_left,
                        top_right: expected.top_right,
                        bottom_right: px(0.0),
                        bottom_left: px(0.0),
                    }
                    .scale(scale);
                    let half = ScaledPixels(0.5);
                    let corners = [
                        point(content.left() + half, content.top() + half),
                        point(content.right() - half, content.top() + half),
                    ];
                    let quads = window.painted_quads();
                    let visible_bottom = quads
                        .iter()
                        .filter(|q| q.background.as_solid() == Some(fill))
                        .map(|q| (q.bounds.intersect(&q.content_mask.bounds).bottom() - content.top()).0 / scale)
                        .fold(0.0_f32, f32::max);
                    assert!(
                        (min_mask_h..=max_mask_h).contains(&visible_bottom),
                        "visible height {visible_bottom} outside {min_mask_h}..={max_mask_h}"
                    );
                    for corner in corners {
                        let hits: Vec<_> = quads
                            .iter()
                            .filter(|q| {
                                q.background.as_solid() == Some(fill)
                                    && q.bounds.contains(&corner)
                                    && q.content_mask.bounds.contains(&corner)
                            })
                            .collect();
                        assert!(!hits.is_empty(), "missing toolbar fill at {corner:?}");
                        for q in hits {
                            assert_eq!(q.bounds.size.height, full_h);
                            assert_eq!(q.corner_radii, radii);
                        }
                    }
                })
                .unwrap();
            });
        };

        // Folded hover mode paints no toolbar backdrop or high-contrast inner fill.
        cx.cx.update(|cx| {
            let fill = color(quick.read(cx).unwrap().interface_theme().chrome);
            cx.update_window(quick.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                assert!(!window.painted_quads().iter().any(|q| q.background.as_solid() == Some(fill)));
            })
            .unwrap();
        });

        // Mid-slide keeps full height and top radii while the clip trims only the bottom.
        cx.cx.update(|cx| {
            quick
                .update(cx, |ws, _, _| {
                    ws.toolbar.pointer_y = Some(4.0);
                    ws.toolbar.reveal.snap(0.25);
                    ws.toolbar.reveal.set(1.0);
                })
                .unwrap();
        });
        assert_top_corners(cx, 1.0, TITLE_H - 1.0);

        // Full reveal and fixed high-contrast mode both keep the top corner radii.
        cx.cx.update(|cx| {
            quick
                .update(cx, |ws, _, _| {
                    ws.motion = Style::Off;
                    ws.toolbar.reveal.snap(1.0);
                })
                .unwrap();
        });
        assert_top_corners(cx, TITLE_H - 0.5, TITLE_H + 0.5);

        cx.cx.update(|cx| {
            quick
                .update(cx, |ws, window, cx| {
                    let mut next = ws.settings.clone();
                    next.quick_terminal_toolbar = ToolbarBehavior::AlwaysShow;
                    ws.apply_settings_from_window(next, window, cx);
                })
                .unwrap();
        });
        assert_top_corners(cx, TITLE_H - 0.5, TITLE_H + 0.5);
    });
}

#[test]
fn quick_toolbar_keyboard_navigation_activates_both_buttons() {
    use gpui_kit::{AppContext as _, KeyDownEvent, KeyUpEvent, Keystroke, PlatformInput};

    fixture("quick_toolbar_keyboard_navigation_activates_both_buttons", |main, app| {
        toggle_from(main, app);
        let quick = owner(app).unwrap();
        focus(quick, app);
        app.update(|cx| {
            crate::workspace::bind_keys(cx);
            quick
                .update(cx, |ws, _, cx| {
                    ws.settings.quick_terminal_toolbar = ToolbarBehavior::ShowOnHover;
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
                    cx.notify();
                })
                .unwrap();
        });
        let key = |app: &mut TestApp, name, down| {
            let keystroke = Keystroke::parse(name).unwrap();
            let event = if down {
                PlatformInput::KeyDown(KeyDownEvent { keystroke, is_held: false, prefer_character_input: false })
            } else {
                PlatformInput::KeyUp(KeyUpEvent { keystroke })
            };
            app.update(|cx| cx.update_window(quick.into(), |_, window, cx| window.dispatch_event(event, cx)).unwrap());
        };
        let focused_button = |app: &mut TestApp| {
            app.update(|cx| {
                quick
                    .update(cx, |ws, window, cx| {
                        assert!(ws.toolbar.focus.contains_focused(window, cx));
                        assert!(!ws.toolbar.focus.is_focused(window));
                        window.focused(cx).unwrap()
                    })
                    .unwrap()
            })
        };
        app.update(|cx| {
            quick
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::OpenPalette, window, cx);
                    let palette = ws.palette.as_mut().unwrap();
                    palette.input.update(cx, |input, cx| input.set_value("Focus Toolbar Tabs", window, cx));
                    palette.refilter(cx);
                    assert_eq!(palette.chosen(), Some(crate::palette::Action::Run(Command::FocusToolbarTabs)));
                })
                .unwrap();
        });
        app.run_until_parked();
        app.update(|cx| {
            quick
                .update(cx, |ws, window, cx| {
                    ws.palette_accept(window, cx);
                    ws.run_pending(window, cx);
                    assert!(ws.palette.is_none());
                })
                .unwrap();
        });
        app.advance_clock(crate::toolbar::TOOLBAR_LINGER * 2);
        assert_eq!(app.update(|cx| quick.read(cx).unwrap().toolbar.reveal.value()), 1.0);
        let commands = focused_button(app);
        key(app, "tab", true);
        let hide = focused_button(app);
        assert_ne!(hide, commands);
        key(app, "shift-tab", true);
        assert_eq!(focused_button(app), commands);

        key(app, "enter", true);
        assert!(app.update(|cx| quick.read(cx).unwrap().palette.is_none()));
        key(app, "enter", false);
        assert!(app.update(|cx| quick.read(cx).unwrap().palette.is_some()));
        app.update(|cx| {
            quick
                .update(cx, |ws, window, cx| {
                    ws.dismiss_palette(window, cx);
                    ws.command_in(Command::FocusToolbarTabs, window, cx);
                })
                .unwrap();
        });
        key(app, "tab", true);
        assert_eq!(focused_button(app), hide);
        key(app, "space", true);
        key(app, "space", false);
        app.run_until_parked();
        assert!(owner(app).is_none(), "Space activates Hide Quick Terminal");
    });
}

#[test]
fn quick_terminal_appearance_changes_only_quick_rendering_and_inherits_live() {
    use crate::{
        settings::{AnimationStyle, ColorScheme, PaneStyle},
        theme::alpha,
        workspace::tests::{install_test_switch, mark_test_attached, pin_test_quick_tab},
    };
    use gpui_kit::AppContext as _;
    use serde_json::json;

    fixture("quick_terminal_appearance_changes_only_quick_rendering_and_inherits_live", |main, app| {
        let initial = Settings::update_committed(|s| {
            s.color_scheme = ColorScheme::Light;
            s.theme_light = Some("Paper".into());
            s.theme_dark = Some("Kiln".into());
            s.tint_with_theme = false;
            s.opacity = 0.8;
            s.animation_style = AnimationStyle::Off;
            s.inactive_surface_opacity = 100;
            s.fade_inactive_windows = false;
            s.quick_terminal_style = Some(ColorScheme::Dark);
            s.quick_terminal_pane_style = Some(PaneStyle::Compact);
            s.quick_terminal_opacity = Some(0.6);
        })
        .unwrap();
        app.update(|cx| {
            main.update(cx, |ws, window, cx| ws.apply_settings_from_window(initial.clone(), window, cx)).unwrap();
        });
        toggle_from(main, app);
        let quick = owner(app).unwrap();
        app.update(|cx| {
            for handle in [main, quick] {
                handle.update(cx, |ws, _, cx| {
                    mark_test_attached(ws);
                    let view = json!({"session_id":"lab", "revision":1, "active_window_id":"w", "windows":[{
                        "window_id":"w", "focused_block_id":"a", "layers":[{
                            "layer_id":"base", "kind":"tiled", "blocks":[{"block_id":"a"}], "layout":{"block_id":"a"}
                        }]
                    }]});
                    assert!(install_test_switch(ws, "lab", view, cx));
                    if ws.is_quick_terminal() {
                        pin_test_quick_tab(ws);
                    }
                }).unwrap();
            }
        });
        let check = |app: &mut TestApp, handle: Handle, dark, gap, opacity| {
            app.update(|cx| {
                let (frame, quads) = cx
                    .update_window(handle.into(), |_, window, cx| {
                        window.draw(cx).clear(cx);
                        (crate::chrome::visible_frame(window), window.painted_quads())
                    })
                    .unwrap();
                let ws = handle.read(cx).unwrap();
                assert_eq!(ws.theme.dark, dark);
                assert_eq!(ws.base_interface_theme().dark, dark);
                assert_eq!(ws.pane_style(), gap);
                if ws.is_quick_terminal() {
                    assert_eq!(ws.surface.stage_area, frame.inset(px(ws.gap())));
                }
                let has_fill = |ink| quads.iter().any(|quad| quad.background.as_solid() == Some(ink));
                assert!(has_fill(alpha(ws.base_interface_theme().chrome, opacity)), "window chrome opacity");
                assert!(has_fill(alpha(ws.theme.bg, opacity)), "pane paper opacity");
            });
        };
        check(app, main, false, PaneStyle::Comfortable, 0.8);
        check(app, quick, true, PaneStyle::Compact, 0.6);

        let apply = |app: &mut TestApp, next: Settings| {
            app.update(|cx| {
                for handle in [main, quick] {
                    handle
                        .update(cx, |ws, window, cx| ws.apply_settings_from_window(next.clone(), window, cx))
                        .unwrap();
                }
            });
        };
        let changed = Settings::update_committed(|s| s.opacity = 0.9).unwrap();
        apply(app, changed);
        check(app, main, false, PaneStyle::Comfortable, 0.9);
        check(app, quick, true, PaneStyle::Compact, 0.6);

        let inherited = Settings::update_committed(|s| {
            s.quick_terminal_style = None;
            s.quick_terminal_pane_style = None;
            s.quick_terminal_opacity = None;
        })
        .unwrap();
        apply(app, inherited);
        check(app, quick, false, PaneStyle::Comfortable, 0.9);

        let changed = Settings::update_committed(|s| {
            s.color_scheme = ColorScheme::Dark;
            s.pane_style = PaneStyle::Compact;
            s.opacity = 0.7;
        })
        .unwrap();
        apply(app, changed);
        check(app, main, true, PaneStyle::Compact, 0.7);
        check(app, quick, true, PaneStyle::Compact, 0.7);
    });
}

#[test]
fn denied_initial_focus_never_arms_blur() {
    fixture("denied_initial_focus_never_arms_blur", |_, app| {
        app.update(|cx| {
            let c = cx.global_mut::<Controller>();
            c.phase = Phase::Shown { active: false };
            assert!(!c.focus(false));
            assert!(!c.focus(true));
            assert!(c.focus(false));
            assert!(!c.focus(false));
            c.phase = Phase::Closing;
            assert!(!c.focus(true));
            assert!(matches!(c.phase, Phase::Closing));
        });
    });
}

#[test]
fn initial_focus_cleanup_spares_a_retried_open_and_a_replacement() {
    fixture("initial_focus_cleanup_spares_a_retried_open_and_a_replacement", |main, app| {
        toggle_from(main, app);
        let first = owner(app).unwrap();
        let stale = app.update(|cx| {
            let stale = InitialFocus::for_test(cx);
            InitialFocus::for_test(cx).close_if_untouched(cx);
            assert!(toggle(Trigger::forwarded(main, None), cx));
            stale
        });
        assert_eq!(owner(app), Some(first));
        assert_eq!(app.update(|cx| first.is_active(cx)), Some(true));
        toggle_from(first, app);
        assert!(owner(app).is_none());
        toggle_from(main, app);
        let replacement = owner(app).unwrap();
        assert_ne!(replacement, first);
        app.update(|cx| stale.close_if_untouched(cx));
        assert_eq!(owner(app), Some(replacement));
    });
}

#[test]
fn initial_focus_cleanup_honors_pending_transfer_close() {
    fixture("initial_focus_cleanup_honors_pending_transfer_close", |main, app| {
        toggle_from(main, app);
        let quick = owner(app).unwrap();
        app.update(|cx| {
            quick.update(cx, |ws, _, cx| ws.test_hold_transfer_close(cx)).unwrap();
            InitialFocus::for_test(cx).close_if_untouched(cx);
        });
        assert_eq!(owner(app), Some(quick));
        assert!(app.update(|cx| matches!(cx.global::<Controller>().phase, Phase::Closing)));
    });
}

#[test]
fn manual_close_invalidates_blur_and_releases_profile_only_on_close() {
    fixture("manual_close_invalidates_blur_and_releases_profile_only_on_close", |main, app| {
        let dir = crate::last_session::state_dir().unwrap();
        let other = lock_profile(&dir).unwrap();
        toggle_from(main, app);
        assert!(owner(app).is_none());
        assert!(app.update(|cx| matches!(cx.global::<Controller>().phase, Phase::Hidden)));
        drop(other);
        toggle_from(main, app);
        let first = owner(app).unwrap();
        focus(first, app);
        focus(main, app);
        assert!(lock_profile(&dir).is_err());
        app.update(|cx| first.update(cx, |_, w, _| w.remove_window()).unwrap());
        assert!(owner(app).is_none());
        toggle_from(main, app);
        let next = owner(app).unwrap();
        app.update(|cx| closed(first.window_id(), cx));
        app.advance_clock(BLUR * 2);
        assert_ne!(first, next);
        assert_eq!(owner(app), Some(next));
        app.update(|cx| main.update(cx, |_, w, _| w.remove_window()).unwrap());
        assert!(app.update(|cx| last_window_quits(cx)));
        focus(next, app);
        toggle_from(next, app);
        assert!(app.update(|cx| cx.windows().is_empty()));
        assert!(lock_profile(&dir).is_ok());
    });
}

#[test]
fn owned_prompt_protects_the_inactive_window() {
    fixture("owned_prompt_protects_the_inactive_window", |main, app| {
        toggle_from(main, app);
        let quick = owner(app).unwrap();
        focus(quick, app);
        let _answer = app.update(|cx| {
            cx.set_prompt_builder(gpui_kit::fallback_prompt_renderer);
            quick.update(cx, |_, w, cx| w.prompt(gpui_kit::PromptLevel::Info, "Lab", None, &["OK"], cx)).unwrap()
        });
        focus(main, app);
        app.advance_clock(BLUR * 2);
        assert_eq!(owner(app), Some(quick));
    });
}

#[test]
fn composition_delays_hide_until_it_ends() {
    fixture("composition_delays_hide_until_it_ends", |main, app| {
        toggle_from(main, app);
        let quick = owner(app).unwrap();
        focus(quick, app);
        app.update(|cx| quick.update(cx, |ws, _, _| ws.surface.marked_text = Some("a".into())).unwrap());
        focus(main, app);
        app.advance_clock(BLUR * 2);
        assert_eq!(owner(app), Some(quick));
        app.update(|cx| quick.update(cx, |ws, _, _| ws.surface.marked_text = None).unwrap());
        app.advance_clock(BLUR * 2);
        assert_eq!(owner(app), None);
    });
}

#[test]
fn resizing_then_blurring_quick_leaves_ordinary_history_alone() {
    fixture("resizing_then_blurring_quick_leaves_ordinary_history_alone", |main, app| {
        let dir = crate::last_session::state_dir().unwrap();
        fs::create_dir_all(&dir).unwrap();
        let files = [dir.join("workspace-window.json"), dir.join("last-session.json")];
        for file in &files {
            fs::write(file, "Lab Alpha").unwrap();
        }
        toggle_from(main, app);
        let quick = owner(app).unwrap();
        focus(quick, app);
        app.update(|cx| quick.update(cx, |_, w, _| w.resize(size(px(543.), px(321.)))).unwrap());
        focus(main, app);
        app.advance_clock(BLUR * 5);
        app.run_until_parked();
        assert!(owner(app).is_none());
        for file in &files {
            assert_eq!(fs::read_to_string(file).unwrap(), "Lab Alpha");
        }
    });
}

fn lock_dir() -> std::path::PathBuf {
    crate::last_session::state_dir().unwrap().join(".rex-ox-quick-terminal")
}

#[test]
fn quick_lock_contends_across_runtime_environments_and_state_aliases() {
    const NAME: &str = "quick_lock_contends_across_runtime_environments_and_state_aliases";
    if !test_workspace_child(module_path!(), NAME, |child, home| {
        let runtime = home.join("runtime");
        fs::create_dir(&runtime).unwrap();
        child.env("XDG_RUNTIME_DIR", runtime);
    }) {
        return;
    }
    let profile = crate::last_session::state_dir().unwrap();
    if std::env::var_os("REX_TEST_CONTENDER").is_some() {
        assert!(matches!(
            lock_profile(&profile).unwrap_err().downcast_ref::<fs::TryLockError>(),
            Some(fs::TryLockError::WouldBlock)
        ));
        return;
    }
    let state = profile.parent().unwrap();
    fs::create_dir_all(&profile).unwrap();
    let alias = state.with_file_name("alias");
    std::os::unix::fs::symlink(state, &alias).unwrap();
    let _owner = lock_profile(&profile).unwrap();
    let test = format!("{}::{NAME}", module_path!().split_once("::").unwrap().1);
    let mut failures = Vec::new();
    for (path, runtime) in [(state, false), (alias.as_path(), true)] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", &test]).env("REX_TEST_CONTENDER", "1").env("XDG_STATE_HOME", path);
        if !runtime {
            child.env_remove("XDG_RUNTIME_DIR");
        }
        let output = child.output().unwrap();
        if !output.status.success() || !String::from_utf8_lossy(&output.stdout).contains("1 passed") {
            failures.push(String::from_utf8_lossy(&output.stdout).into_owned());
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn quick_lock_supports_fresh_and_existing_profiles_with_group_umask() {
    if !test_workspace_child(
        module_path!(),
        "quick_lock_supports_fresh_and_existing_profiles_with_group_umask",
        |_, _| {},
    ) {
        return;
    }
    rustix::process::umask(Mode::WOTH);
    let profile = crate::last_session::state_dir().unwrap();
    let existing = profile.with_file_name("existing");
    fs::create_dir_all(&existing).unwrap();
    assert!(!profile.exists());
    let _fresh = lock_profile(&profile).unwrap();
    let _existing = lock_profile(&existing).unwrap();
    assert_eq!(fs::metadata(&existing).unwrap().mode() & 0o777, 0o775);
    assert_eq!(fs::metadata(lock_dir()).unwrap().mode() & 0o777, 0o700);
    for path in [profile, existing] {
        assert!(matches!(
            lock_profile(&path).unwrap_err().downcast_ref::<fs::TryLockError>(),
            Some(fs::TryLockError::WouldBlock)
        ));
    }
}

#[test]
fn owner_lock_rejects_redirected_or_shared_files() {
    if !test_workspace_child(module_path!(), "owner_lock_rejects_redirected_or_shared_files", |_, _| {}) {
        return;
    }
    let profile = crate::last_session::state_dir().unwrap();
    drop(lock_profile(&profile).unwrap());
    let file = fs::read_dir(lock_dir()).unwrap().next().unwrap().unwrap().path();
    let other = lock_dir().join("other");
    fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&other, &file).unwrap();
    assert!(lock_profile(&profile).is_err());
    fs::remove_file(&file).unwrap();
    drop(lock_profile(&profile).unwrap());
    fs::hard_link(file, other).unwrap();
    assert!(lock_profile(&profile).is_err());
}
