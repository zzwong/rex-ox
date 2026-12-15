use rex_core::{control, pane::Pane};

use super::{super::ordered_queue, *};

#[::core::prelude::v1::test]
fn reselecting_the_current_theme_does_not_pin_the_slot() {
    let dark = Theme::kiln();
    let light = Theme::paper();
    for current in [&dark, &light] {
        assert_eq!(picker_theme_change(current, current.clone()), None);
    }
    assert_eq!(picker_theme_change(&dark, light), Some("Paper".into()));
    let mut edited = dark.clone();
    edited.cursor = 0xabcdef;
    assert_eq!(picker_theme_change(&dark, edited), Some("Kiln".into()));
}

#[::core::prelude::v1::test]
fn clearing_editor_preview_restores_each_windows_current_saved_theme() {
    let dark = Theme::kiln();
    let light = Theme::paper();
    let mut draft = dark.clone();
    draft.ansi[1] = 0x123456;
    assert_ne!(draft, dark);
    assert_eq!(display_theme(&dark, None, Some(&draft)), &draft);
    assert_eq!(display_theme(&light, None, Some(&draft)), &draft);
    assert_eq!(display_theme(&dark, None, None), &dark);
    assert_eq!(display_theme(&light, None, None), &light);

    let mut updated = dark.clone();
    updated.cursor = 0xabcdef;
    assert_ne!(updated, dark);
    assert_eq!(display_theme(&updated, None, Some(&draft)), &draft);
    assert_eq!(display_theme(&updated, None, None), &updated);
}

#[::core::prelude::v1::test]
fn editor_preview_covers_the_picker_without_replacing_it() {
    let saved = Theme::kiln();
    let picker = Theme::paper();
    let mut draft = picker.clone();
    draft.ansi[1] = 0x123456;
    assert_eq!(display_theme(&saved, Some(&picker), Some(&draft)), &draft);
    assert_eq!(display_theme(&saved, None, Some(&draft)), &draft);
    assert_eq!(display_theme(&saved, Some(&picker), None), &picker);
    assert_eq!(display_theme(&saved, None, None), &saved);
}

#[::core::prelude::v1::test]
fn interface_policy_changes_under_a_raw_preview_and_with_equal_saved_slots() {
    use crate::settings::{ColorScheme, Settings};

    let saved = Theme::kiln();
    let picker = Theme::paper();
    let mut draft = picker.clone();
    draft.bg = 0x123456;
    let mut settings = Settings {
        theme_dark: Some(saved.name.clone()),
        theme_light: Some(saved.name.clone()),
        tint_with_theme: false,
        ..Settings::default()
    };
    for (scheme, dark) in [(ColorScheme::Light, false), (ColorScheme::Dark, true)] {
        settings.color_scheme = scheme;
        let effective_dark = settings.effective_dark(false);
        assert_eq!(effective_dark, dark);
        let base = ComponentThemeBase {
            theme: settings.themes().theme(effective_dark),
            tint: settings.tint_with_theme,
            effective_dark,
        };
        assert_eq!(base.theme, saved);
        assert_eq!(base.interface(None, false).dark, dark);
        assert_eq!(base.interface(Some(&draft), false).bg, base.interface(None, false).bg);
        assert_eq!(base.interface(Some(&draft), false).dark, dark);
        for (picker, editor, expected) in
            [(Some(&picker), Some(&draft), &draft), (Some(&picker), None, &picker), (None, None, &saved)]
        {
            assert_eq!(display_theme(&base.theme, picker, editor).terminal_args(true), expected.terminal_args(true));
        }
        let tinted = ComponentThemeBase { tint: true, ..base };
        assert_eq!(tinted.interface(Some(&draft), false), draft);
        assert_eq!(tinted.interface(None, false), saved);
    }
}

#[::core::prelude::v1::test]
fn extended_defaults_follow_the_slot_without_sending_the_preview() {
    let theme = Theme::paper();
    let mut saved = TerminalDefaults::new(&theme, true);
    let mut display = TerminalDefaults::new(&theme, true);
    let mut draft = theme.clone();
    draft.extended.overrides.insert(255, 0x123456);
    assert!(display.update(display_theme(&theme, None, Some(&draft)), true));
    assert_ne!(display.args, saved.args);
    assert_eq!(saved.args, theme.terminal_args(true));

    assert!(saved.update(&theme, false));
    assert!(display.update(&draft, false));
    assert_eq!(display.args, saved.args);
    assert_eq!(saved.args["palette"].as_array().unwrap().len(), 16);
    assert!(!display.update(&theme, false));
    assert!(saved.update(&theme, true));
    assert!(display.update(&theme, true));
    assert_eq!(display.args, saved.args);
    assert_eq!(saved.args["palette"].as_array().unwrap().len(), 256);
}

#[::core::prelude::v1::test]
fn theme_delivery_waits_for_recovery_and_queues_only_the_latest_saved_palette() {
    let theme = Theme::kiln();
    let mut saved = TerminalDefaults::new(&theme, true);
    let mut delivery = ThemeDelivery::default();
    let (tx, mut rx) = ordered_queue::channel();
    let send = |delivery: &mut ThemeDelivery, connection, saved: &TerminalDefaults| {
        delivery.enqueue(&tx, connection, "s", ["pane"].into_iter(), &saved.args);
    };
    let check = |job, expected_connection, args: &Value| {
        let Ordered::SetTheme { connection, payload } = job else {
            panic!("set_theme must be bound to its connection");
        };
        assert_eq!(connection, expected_connection);
        assert_eq!(payload, json!({"session_id": "s", "block_id": "pane", "method": "set_theme", "args": args}));
    };
    send(&mut delivery, 2, &saved);
    assert!(rx.try_recv().is_err());
    delivery.attached();
    send(&mut delivery, 2, &saved);
    check(rx.try_recv().unwrap(), 2, &saved.args);

    delivery.suspend();
    assert!(saved.update(&theme, false));
    delivery.invalidate();
    send(&mut delivery, 2, &saved);
    assert!(saved.update(&theme, true));
    delivery.invalidate();
    send(&mut delivery, 3, &saved);
    assert!(saved.update(&theme, false));
    delivery.invalidate();
    send(&mut delivery, 3, &saved);
    assert!(rx.try_recv().is_err());

    assert!(delivery.recovered(ShownLease::Confirmed));
    send(&mut delivery, 3, &saved);
    check(rx.try_recv().unwrap(), 3, &saved.args);
    send(&mut delivery, 3, &saved);
    assert!(rx.try_recv().is_err());
}

#[::core::prelude::v1::test]
fn recovery_must_be_confirmed_and_does_not_reset_an_accepted_switch() {
    let mut delivery = ThemeDelivery::default();
    let (tx, mut rx) = ordered_queue::channel();
    let args = Theme::paper().terminal_args(true);
    assert!(!delivery.recovered(ShownLease::NeedsAttach));
    delivery.enqueue(&tx, 2, "new", ["pane"].into_iter(), &args);
    assert!(rx.try_recv().is_err());

    delivery.attached();
    delivery.enqueue(&tx, 2, "new", ["pane"].into_iter(), &args);
    assert!(rx.try_recv().is_ok());
    assert!(!delivery.recovered(ShownLease::Confirmed));
    delivery.enqueue(&tx, 2, "new", ["pane"].into_iter(), &args);
    assert!(rx.try_recv().is_err());
}

#[::core::prelude::v1::test]
fn timed_out_reattach_allows_later_slot_changes_and_new_panes_on_the_resumed_socket() {
    let theme = Theme::kiln();
    let mut saved = TerminalDefaults::new(&theme, true);
    let (tx, mut rx) = ordered_queue::channel();
    let mut delivery = ThemeDelivery::default();
    let timeout = control::Unanswered { waited: Duration::from_secs(1) };
    let mut lease = ShownLease::after_attach(&Err(timeout.into()));
    assert!(delivery.recovered(lease));
    assert!(delivery.needs_check());
    lease.observe_attached_clients("resumed", &json!({"clients":[{"client_id":"another-window"}]}));
    assert!(!delivery.checked(lease == ShownLease::Confirmed));
    delivery.enqueue(&tx, 3, "s", ["existing"].into_iter(), &saved.args);
    assert!(rx.try_recv().is_err());

    // A saved change requests fresh evidence rather than replaying the attach.
    assert!(saved.update(&theme, false));
    delivery.invalidate();
    assert!(delivery.needs_check());
    lease.observe_attached_clients("resumed", &json!({"clients":[{"client_id":"resumed"}]}));
    assert!(delivery.checked(lease == ShownLease::Confirmed));
    delivery.enqueue(&tx, 3, "s", ["existing"].into_iter(), &saved.args);
    delivery.enqueue(&tx, 3, "s", ["existing", "new"].into_iter(), &saved.args);
    for block in ["existing", "new"] {
        let Ordered::SetTheme { connection, payload } = rx.try_recv().unwrap() else { panic!("expected set_theme") };
        assert_eq!(connection, 3);
        assert_eq!(payload, json!({"session_id":"s", "block_id":block, "method":"set_theme", "args": saved.args}));
    }
    assert!(rx.try_recv().is_err());
}

#[::core::prelude::v1::test]
fn split_rex_theme_after_snapshot_cannot_replace_the_displayed_defaults() {
    use ghostty_vt::{Terminal, snapshot, style::Palette, terminal::Options};

    let t = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 0 }).unwrap();
    let mut first = snapshot::encode(&t).unwrap().to_vec();
    let display = Theme::paper();
    // With the slot off the mirror must ignore extended defaults in the stream.
    let mut echo = display.terminal_args(false);
    echo["type"] = json!("theme");
    echo["palette"].as_array_mut().unwrap().push(json!("42=010203"));
    first.extend_from_slice(format!("\x1b_rex1;7;{echo}\x1b").as_bytes());
    let mut pane = Pane::new(7).unwrap();
    pane.set_theme(&display.terminal_args(false));
    pane.feed(&first);
    pane.feed(b"\\hi");

    let term = pane.terminal().unwrap();
    assert_eq!(term.cursor_x().unwrap(), 2);
    assert_eq!(term.default_color_palette().unwrap().0[42], Palette::default().0[42]);
}

#[::core::prelude::v1::test]
fn auto_appearance_preserves_a_pinned_slot_and_reveals_the_latest_followed_palette() {
    use crate::{desktop_theme, ghostty_config::source::follow::Palettes, settings::ColorScheme, workspace::tests};

    let name = "auto_appearance_preserves_a_pinned_slot_and_reveals_the_latest_followed_palette";
    tests::with_test_workspace(module_path!(), name, |window, cx| {
        let (publish, palettes) = tokio::sync::watch::channel(std::sync::Arc::new(Palettes::default()));
        desktop_theme::install(palettes, cx);
        window
            .update(cx, |ws, _, cx| {
                ws.settings.color_scheme = ColorScheme::Auto;
                ws.settings.theme_light = Some("Paper".into());
                ws.settings.theme_dark = None;
                ws.system_appearance_changed(false, cx);
                assert_eq!(ws.theme, Theme::paper());
                let defaults = ws.saved_defaults.args.clone();
                ws.preview_theme(Some(Theme::kiln()), cx);

                let mut pair = Palettes::default();
                pair.light.theme.bg = 0xeeeeee;
                pair.dark.theme.bg = 0x112233;
                let dark = pair.dark.theme.clone();
                publish.send_replace(pair.into());
                ws.desktop_theme_changed(cx);
                assert_eq!(ws.saved_theme, Theme::paper());
                assert_eq!(ws.saved_defaults.args, defaults);
                assert_eq!(ws.theme, Theme::kiln());

                ws.system_appearance_changed(true, cx);
                assert_eq!(ws.saved_theme, dark);
                assert_eq!(ws.theme, Theme::kiln());
                ws.preview_theme(None, cx);
                assert_eq!(ws.theme, dark);
                ws.system_appearance_changed(false, cx);
                assert_eq!(ws.theme, Theme::paper());
                assert_eq!(ws.saved_defaults.args, defaults);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn followed_palette_updates_only_eligible_blocks_and_preserves_previews() {
    use crate::{desktop_theme, ghostty_config::source::follow::Palettes, settings::ColorScheme, workspace::tests};

    let name = "followed_palette_updates_only_eligible_blocks_and_preserves_previews";
    tests::with_test_workspace(module_path!(), name, |window, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, _peer) = rt.block_on(tests::test_control_peer());
        let connection = ctl.connection();
        let gate = crate::attachments::Attachments::new(ctl.clone(), connection, "shown".into());
        let stale_checks = [(connection + 1, "shown"), (connection, "elsewhere")]
            .map(|(epoch, session)| rt.block_on(gate.confirm_shown(epoch, session.into())));
        let (publish, palettes) = tokio::sync::watch::channel(std::sync::Arc::new(Palettes::default()));
        desktop_theme::install(palettes, cx);
        window
            .update(cx, |ws, _, cx| {
                let (tx, mut rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                crate::workspace::tests::bootstrap_test_control(ws, ctl, connection);
                crate::workspace::tests::show_test_session(ws, "shown");
                ws.settings.color_scheme = ColorScheme::Dark;
                crate::workspace::tests::show_test_snapshot(
                    ws,
                    json!({"session_id": "shown", "revision": ws.view_floor(), "windows":[{"layers":[{"blocks":[
                        {"block_id":"left", "flavor":"com.superlogical.terminal.shell"},
                        {"block_id":"right", "flavor":"com.superlogical.terminal.shell"},
                        {"block_id":"closed", "flavor":"com.superlogical.terminal.shell"},
                        {"block_id":"other", "flavor":"custom"}
                    ]}]}]}),
                );
                ws.terminals.control_closed("closed");
                ws.theme_delivery.attached();
                ws.preview_theme(Some(Theme::paper()), cx);
                let mut draft = Theme::paper();
                draft.cursor ^= 1;
                set_editor_theme_preview(Some(draft.clone()), cx);
                ws.refresh_display_theme(cx);
                assert!(rx.try_recv().is_err());

                let mut pair = Palettes::default();
                pair.dark.theme.bg = 0x123456;
                let expected = pair.dark.theme.clone();
                publish.send_replace(pair.into());
                ws.desktop_theme_changed(cx);
                assert_eq!(ws.theme, draft);
                assert_eq!(ws.saved_theme, expected);
                let args = expected.terminal_args(ws.settings.extended_palette_dark);
                let check = |job, block| {
                    let Ordered::SetTheme { connection: generation, payload } = job else {
                        panic!("expected set_theme")
                    };
                    assert_eq!(generation, connection);
                    assert_eq!(
                        payload,
                        json!({"session_id":"shown", "block_id":block, "method":"set_theme", "args":args})
                    );
                };
                check(rx.try_recv().unwrap(), "left");
                check(rx.try_recv().unwrap(), "right");
                // Neither enqueued request has received a reply. A duplicate or a
                // preview cancellation must not queue it again.
                ws.desktop_theme_changed(cx);
                ws.send_theme();
                set_editor_theme_preview(None, cx);
                ws.refresh_display_theme(cx);
                assert_eq!(ws.theme, Theme::paper());
                ws.preview_theme(None, cx);
                assert_eq!(ws.theme, expected);
                assert!(rx.try_recv().is_err());

                let mut renamed = Palettes::default();
                renamed.dark.theme = expected.clone();
                renamed.dark.theme.name = "Same colors".into();
                let picked = renamed.dark.theme.clone();
                publish.send_if_modified(|pair| {
                    *pair = renamed.into();
                    false
                });
                assert_eq!(ws.saved_theme_name(), "Same colors");
                assert!(picker_theme_change(ws.picker_base(&ws.settings.themes()), picked).is_none());

                ws.theme_delivery.suspend();
                let mut offline = Palettes::default();
                offline.dark.theme.bg = 0x201e36;
                let latest = offline.dark.theme.clone();
                publish.send_replace(offline.into());
                ws.desktop_theme_changed(cx);
                assert_eq!(ws.saved_theme, latest);
                assert!(rx.try_recv().is_err());
                assert!(ws.theme_delivery.recovered(ShownLease::Confirmed));
                ws.send_theme();
                ws.send_theme();
                for block in ["left", "right"] {
                    let Ordered::SetTheme { payload, .. } = rx.try_recv().unwrap() else {
                        panic!("expected set_theme")
                    };
                    assert_eq!(payload["block_id"], block);
                    assert_eq!(payload["args"], latest.terminal_args(ws.settings.extended_palette_dark));
                }
                assert!(rx.try_recv().is_err());

                ws.theme_delivery = ThemeDelivery::Checking { requested_again: false };
                for check in stale_checks {
                    ws.on_msg(Msg::ThemeAttachmentChecked(check), cx);
                    assert!(matches!(ws.theme_delivery, ThemeDelivery::Checking { .. }));
                    assert!(rx.try_recv().is_err());
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn contrast_repaints_an_open_palette_without_changing_terminal_defaults() {
    use gpui_kit::component::Theme as ComponentTheme;

    use crate::{palette::Mode, settings::ColorScheme, workspace::tests};

    tests::with_test_clipboard_workspace(
        module_path!(),
        "contrast_repaints_an_open_palette_without_changing_terminal_defaults",
        |handle, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, _peer) = rt.block_on(tests::test_control_peer());
            let connection = ctl.connection();
            let (tx, mut rx) = ordered_queue::channel();
            let (saved, display_args, saved_args) = app.update(|cx| {
            SystemContrast::publish(false, cx);
            handle.update(cx, |ws, window, cx| {
                ws.motion = crate::motion::Style::Off;
                ws.settings.color_scheme = ColorScheme::Auto;
                ws.settings.theme_light = Some("Kiln".into());
                ws.settings.theme_dark = Some("Paper".into());
                ws.settings.tint_with_theme = true;
                ws.system_appearance_changed(false, cx);
                ws.open_palette(Mode::Commands, window, cx);
                ws.palette.as_ref().unwrap().input.clone().update(cx, |input, cx| input.replace("tab", window, cx));
                ws.ordered_tx = Some(tx);
                tests::bootstrap_test_control(ws, ctl, connection);
                tests::show_test_session(ws, "shown");
                tests::show_test_snapshot(ws, json!({"session_id":"shown", "revision":ws.view_floor(), "windows":[{"window_id":"tab", "layers":[{"blocks":[{"block_id":"pane", "flavor":"com.superlogical.terminal.shell"}]}]}]}));
                ws.theme_delivery.attached();
                (ws.saved_theme.clone(), ws.display_defaults.args.clone(), ws.saved_defaults.args.clone())
            }).unwrap()
        });
            assert_eq!(saved, Theme::kiln());
            let mut baseline: Option<(crate::palette::Action, Hsla)> = None;
            for high in [false, true, false] {
                app.update(|cx| SystemContrast::publish(high, cx));
                app.update(|cx| {
                    cx.update_window(handle.into(), |root, window, cx| {
                        window.draw(cx).clear(cx);
                        let ws = root.downcast::<Workspace>().unwrap();
                        let ws = ws.read(cx);
                        let palette = ws.palette.as_ref().expect("palette stays open");
                        assert!(palette.input.read(cx).focus_handle(cx).is_focused(window));
                        assert_eq!(palette.query(cx), "tab");
                        let chosen = palette.chosen().expect("the query has a highlighted result");
                        let quads = window.painted_quads();
                        let (ground, edge) =
                            if high { (0xffffff, color(0x727272)) } else { (saved.raised, alpha(saved.text, 0.12)) };
                        assert!(
                            quads.iter().any(|fill| {
                                fill.background.as_solid() == Some(color(ground))
                                    && quads
                                        .iter()
                                        .any(|stroke| stroke.bounds == fill.bounds && stroke.border_color == edge)
                            }),
                            "palette card edge, contrast={high}"
                        );
                        let width = crate::text_field_chrome::RING_WIDTH.scale(window.scale_factor());
                        let ring = quads
                            .iter()
                            .find(|q| {
                                q.border_widths.top == width
                                    && q.border_widths.bottom == width
                                    && q.border_widths.left == width
                                    && q.border_widths.right == width
                            })
                            .expect("palette input outline");
                        if high {
                            assert_eq!(ring.border_color, color(0));
                            assert_eq!(ComponentTheme::global(cx).colors.selection, alpha(0x00469b, 0.25));
                            assert_eq!(&baseline.as_ref().unwrap().0, &chosen);
                        } else {
                            assert_eq!(ComponentTheme::global(cx).colors.selection, alpha(saved.accent, 0.35));
                            assert_eq!(
                                *baseline.get_or_insert_with(|| (chosen.clone(), ring.border_color)),
                                (chosen, ring.border_color)
                            );
                            assert_ne!(ring.border_color, color(0));
                        }
                        assert_eq!(ws.saved_theme, saved);
                        assert_eq!(ws.display_defaults.args, display_args);
                        assert_eq!(ws.saved_defaults.args, saved_args);
                        assert!(rx.try_recv().is_err(), "contrast must not enqueue terminal work");
                    })
                    .unwrap();
                });
            }
            app.update(|cx| SystemContrast::publish(true, cx));
            app.update(|cx| {
                handle
                    .update(cx, |ws, _, cx| {
                        ws.system_appearance_changed(true, cx);
                        assert_eq!(ws.saved_theme, Theme::paper());
                        assert_eq!(ws.interface_theme().chrome, 0x101010);
                        assert_ne!(ws.saved_defaults.args, saved_args);
                        assert!(matches!(rx.try_recv(), Ok(Ordered::SetTheme { .. })));
                    })
                    .unwrap();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn bold_text_follows_the_appearance_with_light_themes() {
    use std::{cell::Cell, rc::Rc};

    use ghostty_vt::{Terminal, style::RgbColor, terminal::Options};

    use crate::settings::{BoldBright, ColorScheme};

    let name = "bold_text_follows_the_appearance_with_light_themes";
    crate::workspace::tests::with_test_workspace(module_path!(), name, |window, cx| {
        window
            .update(cx, |ws, _, cx| {
                let mut tty = Terminal::new(Options { cols: 10, rows: 2, max_scrollback: 0 }).unwrap();
                tty.vt_write(b"\x1b[1;31mA");
                ws.terminals.install_fixture("pane", Pane::for_terminal(tty).unwrap());
                ws.settings.color_scheme = ColorScheme::Auto;
                ws.settings.bold_bright = BoldBright::LightThemes;
                ws.system_dark = true;
                ws.refresh_display_theme(cx);
            })
            .unwrap();
        let notified = Rc::new(Cell::new(false));
        let observed = notified.clone();
        let entity = window.entity(cx).unwrap();
        let _observer = cx.observe(&entity, move |_, _| observed.set(true));
        let hex = |c: RgbColor| u32::from_be_bytes([0, c.r, c.g, c.b]);
        for system_dark in [false, true, false] {
            notified.set(false);
            window
                .update(cx, |ws, _, cx| {
                    // The path the system's appearance signal takes, which has to
                    // reach the panes and repaint the window.
                    ws.system_appearance_changed(system_dark, cx);
                    let mut t = ws.terminals.present("pane").unwrap();
                    t.refresh();
                    let palette = t.pane.terminal().unwrap().color_palette().unwrap().0;
                    let (red, bright_red) = (hex(palette[1]), hex(palette[9]));
                    assert_ne!(red, bright_red);
                    let fg = t.frame.rows[0].spans[0].look.fg;
                    assert_eq!(fg, if system_dark { red } else { bright_red }, "system_dark={system_dark}");
                })
                .unwrap();
            assert!(notified.get(), "system_dark={system_dark} repaints the window");
        }
    });
}
