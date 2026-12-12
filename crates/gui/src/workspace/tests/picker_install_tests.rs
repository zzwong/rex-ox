use super::*;

#[::core::prelude::v1::test]
fn switched_view_drops_only_a_closing_picker_from_another_session() {
    with_test_workspace(
        module_path!(),
        "switched_view_drops_only_a_closing_picker_from_another_session",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let source = ws.shown_id().to_owned();
                    ws.open_switcher(window, cx);
                    ws.close_switcher(window, cx);
                    assert!(ws.switcher.as_ref().unwrap().reveal.closing);
                    ws.install_switched_view(source, focused_pane_view("com.superlogical.terminal.shell"), cx).unwrap();
                    assert!(ws.switcher.as_ref().unwrap().reveal.closing);
                    ws.install_switched_view(
                        "destination".into(),
                        focused_pane_view("com.superlogical.terminal.shell"),
                        cx,
                    )
                    .unwrap();
                    assert!(ws.switcher.is_none());
                    ws.open_switcher(window, cx);
                    ws.install_switched_view("third".into(), focused_pane_view("com.superlogical.terminal.shell"), cx)
                        .unwrap();
                    assert!(ws.switcher_is_open());
                })
                .unwrap();
        },
    );
}

fn press(workspace: WindowHandle<Workspace>, key: &'static str, cx: &mut App) {
    cx.update_window(workspace.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        let key =
            KeyDownEvent { keystroke: Keystroke::parse(key).unwrap(), is_held: false, prefer_character_input: false };
        window.dispatch_event(PlatformInput::KeyDown(key), cx);
    })
    .unwrap();
}

#[::core::prelude::v1::test]
fn enter_in_the_filtered_picker_opens_the_first_listed_session() {
    use futures::StreamExt;

    with_test_workspace(
        module_path!(),
        "enter_in_the_filtered_picker_opens_the_first_listed_session",
        |workspace, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
            workspace
                .update(cx, |ws, window, cx| {
                    ws.rt = rt.handle().clone();
                    bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                    ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), ws.shown_id().to_owned()));
                    let shown = ws.shown_id().to_owned();
                    // An exact "s" further down must not take Enter from the top row.
                    ws.sessions.entries =
                        [(shown.as_str(), "api"), ("docs-id", "docs"), ("website-id", "website"), ("s-id", "s")]
                            .into_iter()
                            .map(|(id, label)| session::SessionEntry { id: id.into(), label: label.into() })
                            .collect();
                    ws.open_switcher(window, cx);
                    let input = ws.switcher.as_ref().unwrap().input.clone();
                    input.update(cx, |i, cx| i.replace_all("s", window, cx));
                })
                .unwrap();
            press(workspace, "enter", cx);
            assert!(!workspace.read(cx).unwrap().switcher_is_open());
            rt.block_on(async {
                loop {
                    let request = tokio::time::timeout(Duration::from_secs(5), peer.next()).await.unwrap();
                    let request: Value = serde_json::from_str(&request.unwrap().unwrap().into_text().unwrap()).unwrap();
                    if request["method"] == "session.attach" {
                        assert_eq!(request["payload"]["session_id"], "docs-id");
                        break;
                    }
                }
                ctl.close();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn escape_in_change_session_clears_then_returns_to_the_command_list() {
    use crate::palette::Mode;

    with_test_workspace(
        module_path!(),
        "escape_in_change_session_clears_then_returns_to_the_command_list",
        |workspace, cx| {
            let typed = |text: &'static str, cx: &mut App| {
                workspace
                    .update(cx, |ws, window, cx| {
                        let input = ws.palette.as_ref().unwrap().input.clone();
                        input.update(cx, |i, cx| i.replace_all(text, window, cx));
                    })
                    .unwrap();
            };
            // Change Session… is available only with a connection.
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, _peer) = rt.block_on(test_control_peer());
            workspace
                .update(cx, |ws, window, cx| {
                    ws.rt = rt.handle().clone();
                    bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                    ws.open_palette(Mode::Commands, window, cx);
                })
                .unwrap();
            // Pick Change Session… from further down the list, so a reset to the
            // top row on the way back would show.
            typed("Session", cx);
            let chosen = |cx: &mut App| workspace.read(cx).unwrap().palette.as_ref().unwrap().chosen();
            let change_session = Some(crate::palette::Action::Run(Command::OpenSessions));
            let top = chosen(cx);
            assert_ne!(top, change_session, "Change Session… must not be the top row for this query");
            let mut moves = 0;
            while chosen(cx) != change_session {
                press(workspace, "down", cx);
                moves += 1;
                assert!(moves < 30, "Change Session… isn't listed for this query");
            }
            let parent = workspace.read(cx).unwrap().palette.as_ref().map(|p| (p.query(cx), p.chosen())).unwrap();
            press(workspace, "enter", cx);
            // The palette runs a chosen row after the frame that showed it.
            workspace.update(cx, |ws, window, cx| ws.run_pending(window, cx)).unwrap();
            assert_eq!(workspace.read(cx).unwrap().palette.as_ref().unwrap().mode, Mode::Sessions);

            typed("s", cx);
            press(workspace, "escape", cx);
            let p = workspace.read(cx).unwrap().palette.as_ref().unwrap();
            assert_eq!((p.mode.clone(), p.query(cx)), (Mode::Sessions, String::new()), "the first Escape only clears");

            press(workspace, "escape", cx);
            let p = workspace.read(cx).unwrap().palette.as_ref().unwrap();
            assert_eq!(p.mode, Mode::Commands);
            assert_eq!((p.query(cx), p.chosen()), parent, "the command list keeps its query and selection");
            ctl.close();
        },
    );
}

/// Types `query` in the popover, or in the palette's session list, with a
/// Studio host holding `studio` and a local session literally named
/// "Studio: deploy", presses Enter, and returns whether the list is still open
/// and the requests that followed.
fn enter_on_qualified_query(
    workspace: WindowHandle<Workspace>,
    cx: &mut App,
    palette: bool,
    studio: &[&str],
    query: &'static str,
) -> (bool, Vec<Value>) {
    use futures::StreamExt;

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
    let studio: Vec<session::SessionEntry> = studio
        .iter()
        .map(|label| session::SessionEntry { id: format!("studio-{label}"), label: (*label).into() })
        .collect();
    workspace
        .update(cx, |ws, window, cx| {
            ws.rt = rt.handle().clone();
            bootstrap_test_control(ws, ctl.clone(), ctl.connection());
            ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), ws.shown_id().to_owned()));
            let shown = ws.shown_id().to_owned();
            ws.sessions.entries = [(shown.as_str(), "api"), ("literal-id", "Studio: deploy")]
                .into_iter()
                .map(|(id, label)| session::SessionEntry { id: id.into(), label: label.into() })
                .collect();
            let address = "https://studio.example.test";
            ws.settings.remote_hosts.push(crate::settings::RemoteHost {
                id: "studio".into(),
                name: "Studio".into(),
                address: address.into(),
                icon: crate::settings::HostIcon::Server,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            });
            // Freshly read, so opening the list doesn't probe the host.
            ws.host_sessions.set_loaded(&rex_core::server::canonical_address(address), studio, Instant::now());
            let input = if palette {
                ws.open_palette(crate::palette::Mode::Sessions, window, cx);
                ws.palette.as_ref().unwrap().input.clone()
            } else {
                ws.open_switcher(window, cx);
                ws.switcher.as_ref().unwrap().input.clone()
            };
            input.update(cx, |i, cx| i.replace_all(query, window, cx));
        })
        .unwrap();
    press(workspace, "enter", cx);
    workspace.update(cx, |ws, window, cx| ws.run_pending(window, cx)).unwrap();
    let ws = workspace.read(cx).unwrap();
    let open = if palette { ws.palette.is_some() } else { ws.switcher_is_open() };
    let requests = rt.block_on(async {
        let mut requests = Vec::new();
        while let Ok(Some(Ok(message))) = tokio::time::timeout(Duration::from_millis(300), peer.next()).await {
            requests.push(serde_json::from_str::<Value>(&message.into_text().unwrap()).unwrap());
        }
        requests
    });
    ctl.close();
    (open, requests)
}

fn asks(requests: &[Value], method: &str) -> Vec<Value> {
    requests.iter().filter(|r| r["method"] == method).map(|r| r["payload"].clone()).collect()
}

/// A qualified name the host already has creates nothing, named or unnamed.
fn enter_does_nothing_for_a_qualified_name_that_exists(
    workspace: WindowHandle<Workspace>,
    cx: &mut App,
    palette: bool,
) {
    let (open, requests) = enter_on_qualified_query(workspace, cx, palette, &["api"], "Studio: api");
    assert!(open, "Enter has no row to run, so the list stays open");
    assert!(asks(&requests, "session.create").is_empty(), "{requests:?}");
    assert!(asks(&requests, "session.attach").is_empty(), "{requests:?}");
}

/// A literal session name wins Enter over the qualified create listed below it.
fn enter_opens_a_literal_name_that_looks_qualified(workspace: WindowHandle<Workspace>, cx: &mut App, palette: bool) {
    let (open, requests) = enter_on_qualified_query(workspace, cx, palette, &[], "Studio: deploy");
    assert!(!open);
    let attach = asks(&requests, "session.attach");
    assert_eq!(attach.first().map(|p| p["session_id"].clone()), Some(json!("literal-id")), "{requests:?}");
}

#[::core::prelude::v1::test]
fn popover_enter_does_nothing_for_a_qualified_name_that_exists() {
    with_test_workspace(module_path!(), "popover_enter_does_nothing_for_a_qualified_name_that_exists", |w, cx| {
        enter_does_nothing_for_a_qualified_name_that_exists(w, cx, false)
    });
}

#[::core::prelude::v1::test]
fn palette_enter_does_nothing_for_a_qualified_name_that_exists() {
    with_test_workspace(module_path!(), "palette_enter_does_nothing_for_a_qualified_name_that_exists", |w, cx| {
        enter_does_nothing_for_a_qualified_name_that_exists(w, cx, true)
    });
}

#[::core::prelude::v1::test]
fn popover_enter_opens_a_literal_name_that_looks_qualified() {
    with_test_workspace(module_path!(), "popover_enter_opens_a_literal_name_that_looks_qualified", |w, cx| {
        enter_opens_a_literal_name_that_looks_qualified(w, cx, false)
    });
}

#[::core::prelude::v1::test]
fn palette_enter_opens_a_literal_name_that_looks_qualified() {
    with_test_workspace(module_path!(), "palette_enter_opens_a_literal_name_that_looks_qualified", |w, cx| {
        enter_opens_a_literal_name_that_looks_qualified(w, cx, true)
    });
}
