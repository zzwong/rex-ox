use super::*;

#[::core::prelude::v1::test]
fn keep_session_shows_the_empty_stage_after_the_last_program_exits() {
    with_test_workspace(
        module_path!(),
        "keep_session_shows_the_empty_stage_after_the_last_program_exits",
        |ws, app| {
            ws.update(app, |ws, window, cx| {
                let original_permit = ws.implicit_end.clone();
                let mut settings = ws.settings.clone();
                settings.last_tab_closing = crate::settings::LastTabClosing::KeepSession;
                ws.apply_settings_from_window(settings, window, cx);
                bootstrap_test_display(ws, "lab", 0);
                show_test_snapshot(
                    ws,
                    json!({
                        "session_id":"lab", "revision":5, "windows":[{"window_id":"tab", "layers":[
                            {"blocks":[{"block_id":"pane"}]}
                        ]}]
                    }),
                );
                let now = Instant::now();
                ws.ends.typed("pane", now);
                ws.on_block_event(1, &json!({"name":"child_exited", "block_id":"pane"}), (0, now, window), cx);
                // Rex can omit `windows` when the session has no tabs.
                let empty = json!({"session_id":"lab", "revision":6});
                let previous = ws.snapshot().raw().clone();
                assert_eq!(ws.ends.cleanup_revision(&original_permit, "lab", &empty, &previous, now), None);
                assert!(ws.apply_view(empty));
                assert!(ws.shows_empty_session());
                assert!(ws.needs_session_close_confirmation("lab"));
            })
            .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_child_exited_event_keeps_its_error_until_the_next_exit() {
    with_test_workspace(module_path!(), "a_child_exited_event_keeps_its_error_until_the_next_exit", |ws, app| {
        ws.update(app, |ws, window, cx| {
            show_test_session(ws, "lab");
            let exited = |payload: Value| json!({"name":"child_exited", "block_id":"pane", "payload":payload});
            let signal = exited(json!({"exit_code": -1, "error": "signal: terminated"}));
            ws.on_block_event(1, &signal, (0, Instant::now(), window), cx);
            assert_eq!(ws.terminals.exit_error("pane"), Some("signal: terminated"));
            ws.on_block_event(2, &exited(json!({"exit_code": 0})), (0, Instant::now(), window), cx);
            assert_eq!(ws.terminals.exit_error("pane"), None);
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_signal_belongs_to_the_program_that_reported_it() {
    with_test_workspace(module_path!(), "a_signal_belongs_to_the_program_that_reported_it", |ws, app| {
        ws.update(app, |ws, window, cx| {
            show_test_session(ws, "lab");
            let event = |name, payload: Value| json!({"name":name, "block_id":"pane", "payload":payload});
            let signal = event("child_exited", json!({"exit_code": -1, "error": "signal: terminated"}));
            let started = |pid| event("process_changed", json!({"foreground": {"pid": pid, "name": "sh"}}));
            let text = |ws: &Workspace, code| ws.pane_note("pane", Some(code)).map(|n| n.text);
            let mut seq = 0;
            let mut send =
                |ws: &mut Workspace, ev: &Value, window: &mut gpui_kit::Window, cx: &mut Context<Workspace>| {
                    seq += 1;
                    ws.on_block_event(seq, ev, (0, Instant::now(), window), cx);
                };

            // The stream's exit record arrives before the control event.
            assert_eq!(text(ws, -1).as_deref(), Some("Exited -1"));
            send(ws, &signal, window, cx);
            assert_eq!(text(ws, -1).as_deref(), Some("Terminated"));

            // A foreground process reported after the exit drops the signal.
            send(ws, &started(41), window, cx);
            assert_eq!(ws.terminals.exit_error("pane"), None);
            assert_eq!(text(ws, -1).as_deref(), Some("Exited -1"));

            // The control event arrives first, then the stream's code.
            send(ws, &signal, window, cx);
            assert_eq!(text(ws, -1).as_deref(), Some("Terminated"));

            // The next program's clean exit reaches the stream before its own
            // event, and before anything says it started: it still reads Exited.
            assert_eq!(text(ws, 0).as_deref(), Some("Exited"));
            send(ws, &started(42), window, cx);
            assert_eq!(text(ws, 0).as_deref(), Some("Exited"));
            send(ws, &event("child_exited", json!({"exit_code": 0})), window, cx);
            assert_eq!(text(ws, 0).as_deref(), Some("Exited"));
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_shell_command_exit_invalidates_the_open_anything_picker() {
    use crate::{activity::TabMark, palette::Mode, shell_roles::ShellRole};

    with_test_workspace(module_path!(), "a_shell_command_exit_invalidates_the_open_anything_picker", |ws, app| {
        ws.update(app, |ws, window, cx| {
            let process = |pid, name| json!({"foreground":{"pid":pid,"name":name}});
            let event = |pid, name| json!({"name":"process_changed","block_id":"b","payload":process(pid, name)});
            show_test_session(ws, "sample");
            ws.activity.load_front("sample", "b", &process(11, "sleep"), 2);
            assert_eq!(ws.activity.tab_mark("b"), Some(TabMark::Shell(ShellRole::Sleep)));
            ws.open_palette(Mode::Anything, window, cx);
            ws.palette.as_mut().unwrap().stale = false;

            ws.on_block_event(1, &event(10, "sh"), (1, Instant::now(), window), cx);
            assert!(!ws.palette.as_ref().unwrap().stale, "an older sample leaves the picker alone");
            ws.on_block_event(3, &event(10, "sh"), (1, Instant::now(), window), cx);
            assert!(ws.palette.as_ref().unwrap().stale);
            assert_eq!(ws.activity.tab_mark("b"), None);
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn owned_status_changes_refresh_shell_icons_in_anything() {
    use crate::{activity::TabMark, palette::Mode, shell_roles::ShellRole};
    use rex_core::program::Program;

    with_test_workspace(module_path!(), "owned_status_changes_refresh_shell_icons_in_anything", |ws, app| {
        ws.update(app, |ws, window, cx| {
            show_test_session(ws, "sample");
            ws.open_palette(Mode::Anything, window, cx);
            let owner = json!({"pid": 11, "name": "sleep"});
            for (session, block) in [("sample", "shown"), ("other", "cached")] {
                ws.activity.load_front(session, block, &json!({"foreground": owner}), 1);
                let shell = Some(TabMark::Shell(ShellRole::Sleep));
                assert_eq!(ws.activity.tab_mark(block), shell);
                for (seq, name, fields, expected) in [
                    (
                        2,
                        "program_status_changed",
                        json!({"id":"","record":{"state":"idle","app":"goose","owner":owner},"reason":"report"}),
                        Some(TabMark::Known(Program::Goose)),
                    ),
                    (3, "program_status_removed", json!({"ids":[""],"reason":"clear"}), shell),
                ] {
                    ws.palette.as_mut().unwrap().stale = false;
                    let event = json!({"name":name,"block_id":block,"payload":fields});
                    if session == ws.shown_id() {
                        ws.on_block_event(seq, &event, (1, Instant::now(), window), cx);
                    } else {
                        ws.on_other_session_event(seq, session, &json!({"type":"block_event","payload":event}), cx);
                    }
                    assert!(ws.palette.as_ref().unwrap().stale);
                    assert_eq!(ws.activity.tab_mark(block), expected);
                }
            }
        })
        .unwrap();
    });
}
