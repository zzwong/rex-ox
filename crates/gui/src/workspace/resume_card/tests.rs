use rex_core::program_resume::{Arguments, CommandKind, Details, Reason, Record, Refusal, Source, State};

use super::{Claim, Lookup, Row, Target, Ticket, argument_text, group_label, record_row, reply_rows, rows};
use crate::workspace::{Command, SwitchIntent};

thread_local! {
    static RENDERED_TEXT: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

// Capture the strings passed to the real card's description, group labels
// and argument labels, including their accessibility values.
pub(super) fn record_rendered_text(text: &str) {
    RENDERED_TEXT.with_borrow_mut(|rendered| {
        if let Some(rendered) = rendered {
            rendered.push(text.to_owned());
        }
    });
}

fn assert_no_environment(text: &str) {
    for private in ["LAB_ALPHA", "lab=only", "LAB_FAKE_TOKEN", "sk-test-SYNTHETIC-0000"] {
        assert!(!text.contains(private), "environment reached the card: {private}");
    }
}

#[test]
fn r31_details_render_metadata_and_only_deliberately_reveal_arguments() {
    use std::time::{Duration, Instant};

    use futures::{SinkExt, StreamExt};
    use gpui_kit::{AppContext, WindowHandle};
    use serde_json::{Value, json};
    use tokio_tungstenite::tungstenite::Message;

    use crate::workspace::{
        Workspace,
        tests::{
            accept_test_peer_with_revision, bootstrap_test_display, install_test_terminal_control, show_test_snapshot,
            with_test_clipboard_workspace,
        },
    };

    fn draw_card(workspace: WindowHandle<Workspace>, app: &mut gpui_kit::TestApp) -> Vec<String> {
        RENDERED_TEXT.set(Some(Vec::new()));
        app.update(|cx| {
            cx.update_window(workspace.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
        });
        RENDERED_TEXT.take().unwrap()
    }

    with_test_clipboard_workspace(
        module_path!(),
        "r31_details_render_metadata_and_only_deliberately_reveal_arguments",
        |workspace, app| {
            let fixture = rex_core::program_resume::stable_r31_fixture();
            let reply = &fixture["direct_reply"];
            assert_eq!(reply["records"][0]["env"][0], "LAB_ALPHA=lab=only");
            assert_eq!(reply["records"][0]["env"][1], "LAB_FAKE_TOKEN=sk-test-SYNTHETIC-0000");
            let session = fixture["live_event"]["payload"]["payload"]["session_id"].as_str().unwrap();
            let block = fixture["live_event"]["payload"]["payload"]["event"]["payload"]["block_id"].as_str().unwrap();
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, mut peer) = rt.block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let (control, peer) = tokio::join!(
                    rex_core::control::Control::connect_as(&endpoint, "fixture"),
                    accept_test_peer_with_revision(&listener, false, 31),
                );
                (control.unwrap().0, peer)
            });
            assert_eq!(ctl.connection_info().unwrap().revision, 31);
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                        bootstrap_test_display(ws, session, ctl.connection());
                        show_test_snapshot(
                            ws,
                            json!({
                                "session_id": session, "revision": 1, "active_window_id": "w1",
                                "windows": [{"window_id": "w1", "focused_block_id": block,
                                    "layers": [{"blocks": [{"block_id": block,
                                        "flavor": "com.superlogical.terminal.shell"}]}]}]
                            }),
                        );
                        ws.surface.window_active = true;
                    })
                    .unwrap()
            });
            let model = ctl.program_resume();
            let mut updates = model.updates();
            rt.block_on(async {
                peer.send(Message::text(fixture["live_event"].to_string())).await.unwrap();
                tokio::time::timeout(Duration::from_secs(2), updates.changed()).await.unwrap().unwrap();
            });
            assert!(matches!(model.state(session, block), State::Present { records, .. }
                if records[0].program.as_deref() == Some("resume-demo")));
            assert!(draw_card(workspace, app).is_empty(), "an event must not open a card");
            rt.block_on(async {
                assert!(
                    tokio::time::timeout(Duration::from_millis(40), peer.next()).await.is_err(),
                    "observing and rendering must not fetch details"
                );
            });

            app.update(|cx| {
                workspace.update(cx, |ws, window, cx| ws.open_resume_card(window, cx)).unwrap();
            });
            app.run_until_parked();
            let request: Value = rt.block_on(async {
                let frame = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
                serde_json::from_str(&frame.into_text().unwrap()).unwrap()
            });
            assert_eq!(request["method"], "com.superlogical.terminal.program_resume_records");
            assert_eq!(request["payload"], json!({"session_id": session, "block_id": block, "args": {}}));
            rt.block_on(async {
                peer.send(Message::text(
                    json!({"type": "response", "id": request["id"], "payload": reply}).to_string(),
                ))
                .await
                .unwrap();
            });
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                rt.block_on(async { tokio::time::sleep(Duration::from_millis(1)).await });
                app.run_until_parked();
                let ready = app.update(|cx| {
                    let ws = workspace.read(cx).unwrap();
                    matches!(ws.resume_card.as_ref().map(|card| &card.claim.lookup), Some(Lookup::Ready(_)))
                });
                if ready {
                    break;
                }
                assert!(Instant::now() < deadline, "the real card did not accept its typed reply");
            }
            app.update(|cx| {
                let ws = workspace.read(cx).unwrap();
                let card = ws.resume_card.as_ref().unwrap();
                let Lookup::Ready(details) = &card.claim.lookup else { panic!("missing details") };
                assert_eq!(details.records[0].program.as_deref(), Some("resume-demo"));
                assert_eq!(details.arguments[0].lines, ["-I", "fixture.py", "--restored"]);
                assert_no_environment(&format!("{details:?}"));
                assert!(card.can_reveal());
                assert!(card.claim.revealed_details().is_none());
            });
            let hidden = draw_card(workspace, app).join("\n");
            assert!(hidden.contains("resume-demo, Reported · Chosen · Trusted"));
            assert!(hidden.contains("Recorded "));
            assert!(hidden.contains(super::ARGUMENTS));
            assert_no_environment(&hidden);
            for argument in ["-I", "fixture.py", "--restored"] {
                assert!(!hidden.contains(argument), "arguments must require Show Arguments");
            }

            app.update(|cx| {
                workspace.update(cx, |ws, window, cx| ws.reveal_resume_arguments(window, cx)).unwrap();
            });
            let revealed = draw_card(workspace, app);
            assert!(revealed.iter().any(|text| text == "Assembled arguments"));
            for argument in ["-I", "fixture.py", "--restored"] {
                assert!(revealed.iter().any(|text| text == argument), "missing revealed argument: {argument}");
            }
            assert!(!revealed.iter().any(|text| text == "resume-demo"), "argv[0] stays metadata only");
            assert_no_environment(&revealed.join("\n"));
            rt.block_on(async {
                assert!(
                    tokio::time::timeout(Duration::from_millis(40), peer.next()).await.is_err(),
                    "revealing arguments must not send another request"
                );
                let mut replacement = fixture["live_event"].clone();
                replacement["seq"] = json!(2);
                peer.send(Message::text(replacement.to_string())).await.unwrap();
                tokio::time::timeout(Duration::from_secs(2), updates.changed()).await.unwrap().unwrap();
            });
            app.run_until_parked();
            let expired = draw_card(workspace, app).join("\n");
            assert!(expired.contains("resume-demo"));
            assert!(!expired.contains("fixture.py"));
            assert!(!expired.contains(super::ARGUMENTS));
            assert_no_environment(&expired);
            app.update(|cx| {
                let ws = workspace.read(cx).unwrap();
                let card = ws.resume_card.as_ref().unwrap();
                assert!(matches!(card.claim.lookup, Lookup::None));
                assert!(!card.can_reveal());
                assert!(card.claim.revealed_details().is_none());
            });
            rt.block_on(async {
                assert!(
                    tokio::time::timeout(Duration::from_millis(40), peer.next()).await.is_err(),
                    "replacement must expire details without a background lookup"
                );
            });
            ctl.close();
        },
    );
}

#[test]
fn program_resume_has_a_shortcut_slot_with_no_default_and_cannot_run_from_a_server_action() {
    let action = crate::actions::ClientActions::new();
    let entry = action.entry("pane.show_program_resume").unwrap();
    assert_eq!(entry.shortcut, Some("pane.show_program_resume"));
    let entries = crate::settings::default_shortcuts();
    let slot = entries.iter().find(|e| e.id == "pane.show_program_resume").expect("a Shortcuts row");
    assert!(slot.default_keys.is_empty(), "no key is bound until the user picks one");
    // A key press and a palette pick are deliberate; a script's action or
    // another client's request is not.
    assert!(SwitchIntent::Chosen.permits(&Command::ShowProgramResume));
    assert!(!SwitchIntent::Automatic.permits(&Command::ShowProgramResume));
}

#[test]
fn a_key_bound_to_the_slot_runs_the_action() {
    use crate::keybind::{self, Chord, Keymap};

    let mut entries = crate::settings::default_shortcuts();
    let chord = Chord::parse("Ctrl+Shift+J").unwrap();
    keybind::record(&mut entries, "pane.show_program_resume", &chord).unwrap();
    assert_eq!(Keymap::new(&entries).chord_command(&chord), Some(Command::ShowProgramResume));
}

#[test]
fn record_times_read_as_an_age() {
    use std::time::{Duration, SystemTime};
    let now = SystemTime::now();
    assert_eq!(super::recorded_ago(now), "Recorded just now");
    assert_eq!(super::recorded_ago(now + Duration::from_secs(30)), "Recorded just now");
    assert_eq!(super::recorded_ago(now - Duration::from_secs(5 * 60 + 5)), "Recorded 5m ago");
    assert_eq!(super::recorded_ago(now - Duration::from_secs(3 * 3600 + 5)), "Recorded 3h ago");
}

#[test]
fn every_projection_state_has_command_free_rows() {
    assert_eq!(rows(&State::Unsupported), [Row::placeholder("This server doesn't report Program Resume")]);
    assert_eq!(rows(&State::Unknown), [Row::placeholder("No report from this pane yet")]);
    assert_eq!(rows(&State::Empty { seq: 3, reason: Reason::Clear }), [Row::placeholder("Nothing to resume")]);
    let first = Record {
        program: Some("fixture-first".into()),
        source: Source::Detected,
        chosen: true,
        trusted: true,
        reported_at: Some("2000-01-01T00:00:00Z".into()),
        ..Record::default()
    };
    let projected = rows(&State::Present { seq: 2, reason: Reason::Detected, records: vec![first, Record::default()] });
    assert_eq!(projected[0].name, "fixture-first");
    assert_eq!(projected[0].facts(), "Detected · Chosen · Trusted");
    let recorded = projected[0].recorded_at.as_deref().unwrap();
    assert!(recorded.starts_with("Recorded ") && recorded.ends_with("d ago"), "{recorded}");
    assert_eq!(projected[1].name, "Unnamed program");
    assert_eq!(projected[1].facts(), "Source not supplied · Not trusted — Reason unavailable");
    assert_eq!(projected[1].recorded_at, None);
}

#[test]
fn source_and_refusal_have_fixed_labels_and_chosen_is_independent() {
    for (source, chosen, refusal, expected) in [
        (Source::Detected, false, Refusal::ExtraArgument, "Detected · Not trusted — Extra argument"),
        (Source::Reported, true, Refusal::WordExcepted, "Reported · Chosen · Not trusted — Excluded word"),
        (Source::Reported, true, Refusal::FlagsDiffer, "Reported · Chosen · Not trusted — Flags differ"),
        (Source::Reported, true, Refusal::FlagNotListed, "Reported · Chosen · Not trusted — Flag not listed"),
        (Source::Detected, false, Refusal::NoRule, "Detected · Not trusted — No rule"),
        (Source::NotSupplied, false, Refusal::Wrapped, "Source not supplied · Not trusted — Wrapped command"),
        (Source::Reported, true, Refusal::ProgramDiffers, "Reported · Chosen · Not trusted — Program differs"),
        (Source::Reported, true, Refusal::FlagValue, "Reported · Chosen · Not trusted — Flag value differs"),
        (Source::Reported, true, Refusal::DirNotAllowed, "Reported · Chosen · Not trusted — Folder not allowed"),
        (
            Source::Reported,
            true,
            Refusal::LaunchUnreadable,
            "Reported · Chosen · Not trusted — Launch command unavailable",
        ),
        (Source::Reported, true, Refusal::ConfigIncomplete, "Reported · Chosen · Not trusted — Rule is incomplete"),
        (Source::Other, false, Refusal::Other, "Source unavailable · Not trusted — Reason unavailable"),
    ] {
        let row = record_row(&Record { source, chosen, refusal: Some(refusal), ..Record::default() });
        assert_eq!(row.facts(), expected);
    }
}

/// The reply's records describe the command the card can reveal; the event
/// projection starts empty after every connect, so its rows may name no
/// program at all.
#[test]
fn ready_details_replace_the_projection_rows() {
    let details = two_groups();
    let earlier = State::Present {
        seq: 1,
        reason: Reason::Detected,
        records: vec![Record { source: Source::Detected, ..details.records[0].clone() }],
    };
    let pending = pending();
    assert_eq!(pending.rows(&earlier)[0].facts(), "Detected · Chosen · Trusted");
    let unavailable = Claim { lookup: Lookup::Unavailable, ..pending };
    assert_eq!(unavailable.rows(&State::Unknown), [Row::placeholder("No report from this pane yet")]);
    let ready = Claim { lookup: Lookup::Ready(details), ..unavailable };
    assert_eq!(ready.rows(&earlier)[0].facts(), "Source not supplied · Chosen · Trusted");
}

#[test]
fn a_reply_with_no_records_reads_as_nothing_to_resume() {
    assert_eq!(
        reply_rows(&Details { records: Vec::new(), arguments: Vec::new() }),
        [Row::placeholder("Nothing to resume")]
    );
}

#[test]
fn an_empty_argument_shows_as_a_muted_pair_of_quotes() {
    assert_eq!(argument_text(""), ("\"\"".into(), true));
    assert_eq!(argument_text("fixture-argument"), ("fixture-argument".into(), false));
    // An argument that really is two quotes stays an argument.
    assert_eq!(argument_text("\"\""), ("\"\"".into(), false));
}

#[test]
fn an_argument_group_names_its_program_only_when_the_card_shows_several_rows() {
    let mut details = two_groups();
    assert_eq!(group_label(&details, &details.arguments[0]), "Assembled arguments");
    assert_eq!(group_label(&details, &details.arguments[1]), "Reported arguments");
    details.records.push(Record::default());
    details.arguments[1].record = 1;
    assert_eq!(group_label(&details, &details.arguments[0]), "fixture-first · Assembled arguments");
    assert_eq!(group_label(&details, &details.arguments[1]), "Unnamed program · Reported arguments");
}

#[test]
fn an_untrusted_single_command_is_not_an_assembled_launch() {
    let mut details = two_groups();
    details.records[0].trusted = false;
    assert_eq!(group_label(&details, &details.arguments[0]), "Assembled arguments");
    details.arguments.pop();
    assert_eq!(group_label(&details, &details.arguments[0]), "Recorded arguments");
}

fn two_groups() -> Details {
    Details {
        records: vec![Record {
            program: Some("fixture-first".into()),
            chosen: true,
            trusted: true,
            ..Record::default()
        }],
        arguments: vec![
            Arguments { record: 0, kind: CommandKind::Assembled, lines: vec!["fixture-assembled".into()] },
            Arguments { record: 0, kind: CommandKind::Reported, lines: vec!["fixture-reported".into()] },
        ],
    }
}

#[test]
fn both_groups_require_reveal_and_both_drop_on_replacement_or_disconnect() {
    for (update, current) in [(Some(2), true), (None, false)] {
        let mut card = Claim { lookup: Lookup::Ready(two_groups()), ..pending() };
        assert!(card.can_reveal());
        assert!(card.revealed_details().is_none());
        card.revealed = true;
        assert_eq!(card.revealed_details().unwrap().arguments.len(), 2);
        card.observe(update, current);
        assert!(!card.can_reveal());
        assert!(card.revealed_details().is_none());
        assert!(matches!(card.lookup, Lookup::None));
    }
}

fn ticket() -> Ticket {
    Ticket {
        target: Target {
            host: "host.test".into(),
            session: "session:fixture".into(),
            tab: "window:fixture".into(),
            block: "block:fixture".into(),
            generation: 1,
        },
        update: Some(1),
        id: 1,
    }
}

fn pending() -> Claim {
    Claim { ticket: ticket(), lookup: Lookup::Pending, revealed: false, retired: false }
}

#[tokio::test]
async fn menu_resume_waits_for_both_the_reply_and_its_view() {
    use futures::FutureExt;
    use tokio::sync::watch;

    use super::{FocusView, wait_for_resume_focus};

    for view_first in [false, true] {
        let (focus, reply) = watch::channel(None);
        let (shown, view) = watch::channel(1);
        let mut ready = std::pin::pin!(wait_for_resume_focus(reply, view));
        assert!(ready.as_mut().now_or_never().is_none());
        if view_first {
            shown.send_replace(2);
        } else {
            focus.send_replace(Some(FocusView::Confirmed(2)));
        }
        assert!(ready.as_mut().now_or_never().is_none());
        if view_first {
            focus.send_replace(Some(FocusView::Confirmed(2)));
        } else {
            shown.send_replace(2);
        }
        assert!(ready.await);
    }
}

#[tokio::test]
async fn menu_resume_does_not_accept_an_unanswered_or_refused_focus() {
    use tokio::sync::watch;

    use super::{FocusView, wait_for_resume_focus};

    for result in [Some(FocusView::Unanswered(2)), None] {
        let (focus, reply) = watch::channel(result);
        let (_shown, view) = watch::channel(2);
        drop(focus);
        assert!(!wait_for_resume_focus(reply, view).await);
    }
}

#[test]
fn only_a_current_menu_resume_wait_consumes_escape() {
    use std::time::Duration;

    use futures::StreamExt;
    use gpui_kit::{KeyDownEvent, Keystroke, Point};
    use serde_json::{Value, json};

    use crate::{
        contextmenu::Entry,
        workspace::tests::{install_test_terminal_peer, with_test_workspace},
    };

    let key =
        |key| KeyDownEvent { keystroke: Keystroke::parse(key).unwrap(), is_held: false, prefer_character_input: false };
    with_test_workspace(module_path!(), "only_a_current_menu_resume_wait_consumes_escape", move |workspace, cx| {
        for (focus_changes, local_return, consumes_escape) in [
            (&["b2"][..], false, true),
            (&["b2", "b1"], false, false),
            (&["b1", "b2"], false, true),
            (&["b2", "b1", "b2"], false, false),
            (&[], false, false),
            (&["b2"], true, false),
        ] {
            let (rt, mut peer) = workspace
                .update(cx, |ws, window, cx| {
                    let peer = install_test_terminal_peer(ws);
                    ws.surface.window_active = true;
                    let mut snapshot = ws.snapshot().raw().clone();
                    snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(json!({
                        "block_id": "b2", "flavor": "com.superlogical.terminal.shell",
                    }));
                    crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    ws.open_context_menu(
                        vec![Entry::item(super::LABEL, Command::ShowProgramResume)],
                        Some("b2".into()),
                        Point::default(),
                        cx,
                    );
                    assert!(ws.context_menu_key(&key("down"), window, cx));
                    assert!(ws.context_menu_key(&key("enter"), window, cx));
                    peer
                })
                .unwrap();
            rt.block_on(async {
                let frame = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
                let request: Value = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
                assert_eq!(request["method"], "session.focus_block");
                assert_eq!(request["payload"]["block_id"], "b2");
                // Keep the reply outstanding until after the Escape checks.
            });
            workspace
                .update(cx, |ws, window, cx| {
                    let mut reached = false;
                    let mut retired = false;
                    for &block in focus_changes {
                        let mut view = ws.snapshot().raw().clone();
                        view["session_id"] = json!("fixture");
                        view["revision"] = json!(ws.view_floor() + 1);
                        view["windows"][0]["focused_block_id"] = json!(block);
                        ws.on_view(view);
                        assert_eq!(ws.focused_block().as_deref(), Some(block));
                        if block == "b2" {
                            reached = true;
                        } else if reached {
                            retired = true;
                        }
                        assert_eq!(
                            ws.pending_resume_focus.is_none(),
                            retired,
                            "the held request must retire on the first departure from b2, not before",
                        );
                        assert!(!ws.resume_card_for("b2"), "the focus reply is still held");
                    }
                    if local_return {
                        ws.focus_pane("b1", cx);
                    }
                    assert_eq!(
                        ws.context_menu_key(&key("escape"), window, cx),
                        consumes_escape,
                        "only the focused target owns Escape after server views {focus_changes:?}, local return: {local_return}",
                    );
                    assert!(ws.pending_resume_focus.is_none());
                    assert!(!ws.context_menu_key(&key("escape"), window, cx));
                    assert!(!ws.resume_card_for("b2"));
                })
                .unwrap();
        }
    });
}

#[test]
fn tab_menu_cancels_pending_resume_and_gets_the_first_escape() {
    use std::time::Duration;

    use futures::StreamExt;
    use gpui_kit::{AppContext, KeyDownEvent, Keystroke, Point};
    use serde_json::{Value, json};

    use crate::{
        contextmenu::Entry,
        tab_menu::Place,
        workspace::tests::{install_test_terminal_peer, with_test_workspace},
    };

    let key =
        |key| KeyDownEvent { keystroke: Keystroke::parse(key).unwrap(), is_held: false, prefer_character_input: false };
    with_test_workspace(
        module_path!(),
        "tab_menu_cancels_pending_resume_and_gets_the_first_escape",
        move |workspace, cx| {
            let (rt, mut peer) = workspace
                .update(cx, |ws, window, cx| {
                    let peer = install_test_terminal_peer(ws);
                    ws.surface.window_active = true;
                    let mut snapshot = ws.snapshot().raw().clone();
                    snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(json!({
                        "block_id": "b2", "flavor": "com.superlogical.terminal.shell",
                    }));
                    crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    ws.open_context_menu(
                        vec![Entry::item(super::LABEL, Command::ShowProgramResume)],
                        Some("b2".into()),
                        Point::default(),
                        cx,
                    );
                    assert!(ws.context_menu_key(&key("down"), window, cx));
                    assert!(ws.context_menu_key(&key("enter"), window, cx));
                    peer
                })
                .unwrap();
            rt.block_on(async {
                let frame = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
                let request: Value = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
                assert_eq!(request["method"], "session.focus_block");
                assert_eq!(request["payload"]["block_id"], "b2");
                // Keep the focus reply held for the whole test.
            });
            workspace
                .update(cx, |ws, window, cx| {
                    let mut view = ws.snapshot().raw().clone();
                    view["session_id"] = json!("fixture");
                    view["revision"] = json!(ws.view_floor() + 1);
                    view["windows"][0]["focused_block_id"] = json!("b2");
                    let tab = view["windows"][0]["window_id"].as_str().unwrap().to_owned();
                    ws.on_view(view);
                    assert_eq!(ws.focused_block().as_deref(), Some("b2"));
                    assert!(ws.pending_resume_focus.is_some());

                    ws.open_tab_menu(&tab, Place::Toolbar, Point::default(), window, cx);
                    assert!(ws.tab_menu_has_keys());
                    assert!(ws.pending_resume_focus.is_none(), "a late focus reply must not open a card over the menu");
                })
                .unwrap();
            cx.update_window(workspace.into(), |_, window, cx| {
                assert!(window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx));
            })
            .unwrap();
            workspace
                .update(cx, |ws, _, _| {
                    assert!(!ws.tab_menu_has_keys(), "the first Escape must close the tab menu");
                    assert!(!ws.resume_card_for("b2"), "the reply is still held");
                })
                .unwrap();
        },
    );
}

#[test]
fn cannot_accept_after_switch_disconnect_or_supersession() {
    let request = ticket();
    assert!(request.matches(&request, Some(&request.target), Some(1)));
    assert!(!request.matches(&request, None, Some(1)));
    for target in [
        Target { host: "other.test".into(), ..request.target.clone() },
        Target { session: "session:next".into(), ..request.target.clone() },
        Target { tab: "window:next".into(), ..request.target.clone() },
        Target { block: "block:next".into(), ..request.target.clone() },
        Target { generation: 2, ..request.target.clone() },
    ] {
        assert!(!request.matches(&request, Some(&target), Some(1)));
    }
    let reopened = Ticket { id: 2, ..request.clone() };
    assert!(!reopened.matches(&request, Some(&request.target), Some(1)));
}

#[test]
fn newer_same_block_replacement_and_empty_snapshot_both_supersede_a_lookup() {
    let request = ticket();
    for new_stamp in [Some(2), Some(3)] {
        assert!(!request.matches(&request, Some(&request.target), new_stamp));
    }
    let before_first_report = Ticket { update: None, ..request };
    assert!(!before_first_report.matches(&before_first_report, Some(&before_first_report.target), Some(1)));
}

/// The workspace drops a reply released after the focused pane changed, so
/// nothing of the old block's details is left behind even if focus comes back.
#[test]
fn a_reply_after_the_focused_block_moved_shows_nothing() {
    let request = ticket();
    let mut card = pending();
    let mut moved = Target { block: "block:next".into(), ..request.target.clone() };
    card.retire_if_moved(Some(&moved));
    assert!(card.retired);
    assert!(matches!(card.lookup, Lookup::None), "the loading line goes with the details");
    assert!(!card.accepts(&request, Some(&moved), Some(1), true), "the reply is dropped");

    // Coming back to the block is a new card, not this one.
    moved.block = request.target.block.clone();
    assert!(!card.accepts(&request, Some(&moved), Some(1), true));
    assert!(!card.can_reveal());
    assert!(matches!(card.lookup, Lookup::None));

    // Losing the window retires the claim the same way.
    let mut card = pending();
    card.retire_if_moved(None);
    assert!(card.retired && matches!(card.lookup, Lookup::None));
}

#[test]
fn details_and_late_replies_expire_on_pane_host_or_generation_changes() {
    let request = ticket();
    for target in [
        Target { block: "block:next".into(), ..request.target.clone() },
        Target { host: "other.test".into(), ..request.target.clone() },
        Target { generation: 2, ..request.target.clone() },
    ] {
        let mut card = pending();
        card.retire_if_moved(Some(&target));
        if card.accepts(&request, Some(&target), request.update, true) {
            card.lookup = Lookup::Ready(two_groups());
        }
        assert!(!card.can_reveal());
        assert!(card.revealed_details().is_none());

        let mut ready = Claim { lookup: Lookup::Ready(two_groups()), revealed: true, ..pending() };
        assert!(ready.revealed_details().is_some());
        ready.retire_if_moved(Some(&target));
        assert!(matches!(ready.lookup, Lookup::None));
        assert!(!ready.can_reveal());
        assert!(ready.revealed_details().is_none());
    }
}

#[test]
fn a_reply_is_dropped_once_its_block_saw_a_newer_event() {
    let request = ticket();
    let mut card = pending();
    card.observe(Some(2), true);
    assert!(matches!(card.lookup, Lookup::None));
    assert!(!card.accepts(&request, Some(&request.target), Some(1), true));
    // A revoked inspection drops the details even when the rows are unchanged.
    let mut card = pending();
    card.observe(Some(1), false);
    assert!(matches!(card.lookup, Lookup::None));
}
