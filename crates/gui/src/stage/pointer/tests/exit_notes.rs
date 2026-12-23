use super::*;

#[test]
fn pressing_the_exit_note_focuses_its_pane_and_does_nothing_else() {
    use crate::workspace::tests::install_test_terminal_peer;
    use futures::StreamExt;
    use gpui_kit::{AppContext, Modifiers, MouseButton, MouseDownEvent};
    use std::time::Duration;

    use super::super::super::note;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "pressing_the_exit_note_focuses_its_pane_and_does_nothing_else",
        |workspace, cx| {
            for exited in [false, true] {
                let (rt, mut peer) = workspace
                    .update(cx, |ws, _, _| {
                        let control = install_test_terminal_peer(ws);
                        exited_panes(ws, exited.then_some(3), crate::settings::HeaderMode::Always);
                        control
                    })
                    .unwrap();
                cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                let mut next = async || loop {
                    let frame = peer.next().await.unwrap().unwrap().into_text().unwrap();
                    let request: serde_json::Value = serde_json::from_str(&frame).unwrap();
                    if request["method"] != "block_creator.list" {
                        break request;
                    }
                };
                // Whatever drawing asked for comes before the press.
                rt.block_on(async { while tokio::time::timeout(Duration::from_millis(200), next()).await.is_ok() {} });
                workspace
                    .update(cx, |ws, window, cx| {
                        let r = ws.painted_bounds("b1").unwrap();
                        let top = ws.pane_note_top("b1", r);
                        let expected = note::note_bounds(&note::exit_note(3, None), r, top, window);
                        let drawn = ws.surface.note_bounds.get("b1").copied();
                        assert_eq!(
                            drawn,
                            exited.then_some(expected),
                            "the note is drawn and recorded only once the program ends"
                        );
                        assert!(ws.painted_bounds("b2").is_some_and(|b2| !b2.contains(&expected.center())));
                        ws.surface.drag = None;
                        ws.mouse_down(
                            &MouseDownEvent {
                                button: MouseButton::Left,
                                position: expected.center(),
                                modifiers: Modifiers::default(),
                                click_count: 1,
                                first_mouse: false,
                            },
                            window,
                            cx,
                        );
                        assert_eq!(
                            matches!(ws.surface.drag, Some(super::Drag::Select(_))),
                            !exited,
                            "a press on the note must not start a selection"
                        );
                        ws.surface.drag = None;
                    })
                    .unwrap();
                rt.block_on(async {
                    let request = tokio::time::timeout(Duration::from_secs(2), next()).await.unwrap();
                    assert_eq!(request["method"], "session.focus_block");
                    assert_eq!(request["payload"], serde_json::json!({"session_id": "fixture", "block_id": "b1"}));
                    let extra = tokio::time::timeout(Duration::from_millis(100), next()).await;
                    assert!(extra.is_err(), "unexpected request after pressing the note: {extra:?}");
                });
            }
        },
    );
}

#[test]
fn the_exit_note_says_terminated_once_rex_reports_a_signal() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "the_exit_note_says_terminated_once_rex_reports_a_signal",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    preview_workspace(ws, b"$ ");
                    let text = |ws: &crate::workspace::Workspace, code| ws.pane_note("b1", code).map(|n| n.text);
                    assert_eq!(text(ws, None), None);
                    assert_eq!(text(ws, Some(0)).as_deref(), Some("Exited"));
                    assert_eq!(text(ws, Some(-1)).as_deref(), Some("Exited -1"));
                    ws.terminals.program_exited("b1", Some("signal: terminated"));
                    assert_eq!(text(ws, Some(-1)).as_deref(), Some("Terminated"));
                    ws.terminals.program_exited("b1", Some("exit status 3"));
                    assert_eq!(text(ws, Some(3)).as_deref(), Some("Exited 3"));
                })
                .unwrap();
        },
    );
}

/// b2 focused in the base layer, and b1 beside it or floating over it,
/// each holding a selection. b1's program ended with code 3. The panes are
/// placed and the notes laid out as a frame would.
fn note_fixture(
    ws: &mut crate::workspace::Workspace,
    headers: crate::settings::HeaderMode,
    floating: bool,
    window: &gpui_kit::Window,
) -> (String, String) {
    use serde_json::json;
    ws.settings.focus_follows_mouse = false;
    ws.settings.right_click_menu = true;
    ws.settings.pane_headers = headers;
    let block = |id| json!({"block_id":id, "flavor":"com.superlogical.terminal.shell"});
    let mut layers =
        vec![json!({"layer_id":"base", "kind":"tiled", "layout":{"block_id":"b2"}, "blocks":[block("b2")]})];
    if floating {
        layers.push(json!({"layer_id":"float", "kind":"floating", "bounds":[0.1,0.1,0.6,0.6],
            "layout":{"block_id":"b1"}, "blocks":[block("b1")]}));
    } else {
        layers[0]["layout"] = json!({"split":{"direction":"horizontal", "ratio":0.5,
            "before":{"block_id":"b1"}, "after":{"block_id":"b2"}}});
        layers[0]["blocks"] = json!([block("b1"), block("b2")]);
    }
    let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w1",
        "windows":[{"window_id":"w1", "focused_block_id":"b2", "layers":layers}]});
    let metrics = preview_workspace_with_view(ws, b"", view);
    let mut exited = mouse_pane(b"lab$ exit 3");
    assert!(exited.select_all());
    exited.exit_code = Some(3);
    let own = exited.selection_text().unwrap();
    install_test_mirror(ws, "b1", exited);
    let mut other = mouse_pane(b"other selection");
    assert!(other.select_all());
    let selection = other.selection_text().unwrap();
    install_test_mirror(ws, "b2", other);
    let area = box_at(0.0, 0.0, 640.0, 480.0);
    ws.surface.placement = crate::split::place_window(&ws.snapshot().raw()["windows"][0], area, 4.0);
    ws.surface.painted = ws.surface.placement.panes.clone();
    ws.update_painted_grids(&metrics, area, 1.0, Instant::now());
    let painted = ws.surface.painted.clone();
    ws.place_notes(&painted, window);
    (own, selection)
}

/// The requests the peer received, other than block creator listings,
/// until it has been quiet for a moment.
fn requests_after(
    rt: &tokio::runtime::Runtime,
    peer: &mut crate::workspace::tests::TestPeer,
) -> Vec<serde_json::Value> {
    use futures::StreamExt;
    rt.block_on(async {
        let mut out = Vec::new();
        while let Ok(Some(Ok(frame))) = tokio::time::timeout(std::time::Duration::from_millis(200), peer.next()).await {
            let Ok(text) = frame.into_text() else { continue };
            let request: serde_json::Value = serde_json::from_str(&text).unwrap();
            if request["method"] != "block_creator.list" {
                out.push(request);
            }
        }
        out
    })
}

fn focus_b1() -> Vec<serde_json::Value> {
    vec![serde_json::json!({"session_id": "fixture", "block_id": "b1"})]
}

fn methods(requests: &[serde_json::Value], method: &str) -> Vec<serde_json::Value> {
    requests.iter().filter(|r| r["method"] == method).map(|r| r["payload"].clone()).collect()
}

#[test]
fn a_press_on_the_note_below_a_sliding_bar_only_focuses_its_pane() {
    use crate::{
        header::HEADER,
        motion::{Feel, Spring},
        settings::HeaderMode,
        workspace::tests::install_test_terminal_peer,
    };
    use gpui_kit::MouseButton;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "a_press_on_the_note_below_a_sliding_bar_only_focuses_its_pane",
        |workspace, cx| {
            let mut inside_strip = 0;
            // Part way in while revealing and while hiding.
            for (shown, target) in [(0.25, 1.0), (0.6, 1.0), (0.75, 0.0), (0.25, 0.0)] {
                let (rt, mut peer) = workspace
                    .update(cx, |ws, window, cx| {
                        let control = install_test_terminal_peer(ws);
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        note_fixture(ws, HeaderMode::Hover, false, window);
                        let mut spring = Spring::new(shown, Feel::Quick);
                        spring.set(target);
                        ws.surface.header_shown.insert("b1".into(), spring);
                        let painted = ws.surface.painted.clone();
                        ws.place_notes(&painted, window);
                        let r = ws.painted_bounds("b1").unwrap();
                        let bar = ws.painted_tiled_bar("b1", r).unwrap();
                        let note = ws.surface.note_bounds["b1"];
                        assert!(note.top() >= bar.bottom(), "{shown}->{target}: the bar at {bar:?} lies over {note:?}");
                        let at = point(note.center().x, note.top() + px(0.25));
                        if at.y < r.top() + px(HEADER) {
                            inside_strip += 1;
                            if target > 0.5 {
                                assert_eq!(ws.header_at(at).as_deref(), Some("b1"), "the full strip claims the point");
                            }
                        }
                        ws.mouse_down(&press(MouseButton::Left, at, false), window, cx);
                        assert!(ws.surface.drag.is_none() && ws.surface.header_press.is_none(), "{shown}->{target}");
                        assert!(ws.surface.menu.is_none());
                        control
                    })
                    .unwrap();
                let requests = requests_after(&rt, &mut peer);
                assert_eq!(methods(&requests, "session.focus_block"), focus_b1(), "{shown}->{target}");
                assert_eq!(requests.len(), 1, "{shown}->{target}: {requests:?}");
            }
            assert!(inside_strip > 0, "some press lands inside the full header strip");
        },
    );
}

#[test]
fn only_a_primary_press_on_the_note_does_anything() {
    use crate::{settings::HeaderMode, workspace::tests::install_test_terminal_peer};
    use gpui_kit::MouseButton;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "only_a_primary_press_on_the_note_does_anything",
        |workspace, cx| {
            for (headers, floating, button, alt) in [
                (HeaderMode::Always, false, MouseButton::Right, false),
                (HeaderMode::Always, false, MouseButton::Middle, false),
                (HeaderMode::Hover, false, MouseButton::Right, false),
                (HeaderMode::Hover, false, MouseButton::Left, false),
                (HeaderMode::Always, true, MouseButton::Left, true),
                (HeaderMode::Always, true, MouseButton::Right, false),
                (HeaderMode::Hidden, true, MouseButton::Left, false),
            ] {
                let case = format!("{headers:?} floating={floating} {button:?} alt={alt}");
                let (rt, mut peer) = workspace
                    .update(cx, |ws, window, cx| {
                        let control = install_test_terminal_peer(ws);
                        let (own, other) = note_fixture(ws, headers, floating, window);
                        let note = ws.surface.note_bounds["b1"];
                        ws.mouse_down(&press(button, note.center(), alt), window, cx);
                        assert!(ws.surface.drag.is_none(), "{case}: no drag");
                        assert!(ws.surface.menu.is_none(), "{case}: no menu");
                        assert!(ws.surface.header_press.is_none(), "{case}");
                        let text =
                            |ws: &crate::workspace::Workspace, b| ws.terminals.get(b).unwrap().pane.selection_text();
                        assert_eq!(text(ws, "b1"), Some(own), "{case}: the pane keeps its selection");
                        assert_eq!(text(ws, "b2"), Some(other), "{case}: the other pane keeps its selection");
                        control
                    })
                    .unwrap();
                let requests = requests_after(&rt, &mut peer);
                let expected = if button == MouseButton::Left { focus_b1() } else { Vec::new() };
                assert_eq!(methods(&requests, "session.focus_block"), expected, "{case}");
                assert_eq!(requests.len(), expected.len(), "{case}: {requests:?}");
            }
        },
    );
}

#[test]
fn the_notes_follow_each_frame_for_hover_and_removal() {
    use gpui_kit::AppContext;
    use serde_json::json;

    use crate::settings::HeaderMode;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "the_notes_follow_each_frame_for_hover_and_removal",
        |workspace, cx| {
            let draw = |cx: &mut gpui_kit::App| {
                cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            };
            let view = |revision: u64, ratio: f64, both: bool| {
                let block = |id| json!({"block_id":id, "flavor":"com.superlogical.terminal.shell"});
                let layer = if both {
                    json!({"layer_id":"base", "kind":"tiled", "blocks":[block("b1"), block("b2")],
                        "layout":{"split":{"direction":"horizontal", "ratio":ratio,
                            "before":{"block_id":"b1"}, "after":{"block_id":"b2"}}}})
                } else {
                    json!({"layer_id":"base", "kind":"tiled", "blocks":[block("b2")], "layout":{"block_id":"b2"}})
                };
                json!({"revision":revision, "active_window_id":"w1",
                    "windows":[{"window_id":"w1", "focused_block_id":"b2", "layers":[layer]}]})
            };
            workspace
                .update(cx, |ws, _, _| {
                    ws.motion = crate::motion::Style::Off;
                    ws.settings.focus_follows_mouse = false;
                    ws.settings.pane_headers = HeaderMode::Hover;
                    preview_workspace_with_view(ws, b"", view(1, 0.5, true));
                    let mut exited = mouse_pane(b"lab$ exit 3");
                    exited.exit_code = Some(3);
                    install_test_mirror(ws, "b1", exited);
                    install_test_mirror(ws, "b2", mouse_pane(b"lab$ "));
                })
                .unwrap();
            draw(cx);
            let resting = workspace
                .update(cx, |ws, _, _| {
                    let resting = ws.surface.note_bounds["b1"];
                    // A pointer that stays on the resting note doesn't call the bar.
                    ws.surface.pointer = Some(resting.center());
                    resting
                })
                .unwrap();
            draw(cx);
            assert_eq!(workspace.read(cx).unwrap().surface.header_hover, None);
            // One frame with b1 wider moves the note away from the pointer,
            // which is now on the bar's reveal strip.
            workspace.update(cx, |ws, _, _| ws.on_view(view(2, 0.7, true))).unwrap();
            draw(cx);
            let ws = workspace.read(cx).unwrap();
            let moved = ws.surface.note_bounds["b1"];
            assert!(!moved.contains(&resting.center()), "{moved:?} {resting:?}");
            assert_eq!(ws.surface.header_hover.as_deref(), Some("b1"), "hover uses this frame's note");

            workspace
                .update(cx, |ws, _, _| {
                    ws.surface.pointer = None;
                    ws.on_view(view(3, 0.5, false));
                })
                .unwrap();
            draw(cx);
            assert!(workspace.read(cx).unwrap().surface.note_bounds.is_empty(), "a removed pane leaves no note");
        },
    );
}

#[test]
fn a_floating_gutter_over_a_hidden_note_takes_the_press() {
    use crate::workspace::tests::install_test_terminal_peer;
    use gpui_kit::MouseButton;
    use serde_json::json;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "a_floating_gutter_over_a_hidden_note_takes_the_press",
        |workspace, cx| {
            let (rt, mut peer) = workspace
                .update(cx, |ws, window, cx| {
                    let control = install_test_terminal_peer(ws);
                    ws.settings.focus_follows_mouse = false;
                    ws.settings.pane_headers = crate::settings::HeaderMode::Always;
                    let block = |id| json!({"block_id":id, "flavor":"com.superlogical.terminal.shell"});
                    // A split card over the right of b1, its gutter across b1's note.
                    let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w1",
                        "windows":[{"window_id":"w1", "focused_block_id":"b1", "layers":[
                            {"layer_id":"base", "kind":"tiled", "layout":{"block_id":"b1"}, "blocks":[block("b1")]},
                            {"layer_id":"float", "kind":"floating", "bounds":[0.6, 0.0, 0.4, 0.5],
                                "layout":{"split":{"direction":"horizontal", "ratio":0.8,
                                    "before":{"block_id":"f1"}, "after":{"block_id":"f2"}}},
                                "blocks":[block("f1"), block("f2")]}]}]});
                    let metrics = preview_workspace_with_view(ws, b"", view);
                    let mut exited = mouse_pane(b"lab$ exit 3");
                    exited.exit_code = Some(3);
                    install_test_mirror(ws, "b1", exited);
                    install_test_mirror(ws, "f1", mouse_pane(b"lab$ "));
                    install_test_mirror(ws, "f2", mouse_pane(b"lab$ "));
                    let area = box_at(0.0, 0.0, 640.0, 480.0);
                    ws.surface.placement = crate::split::place_window(&ws.snapshot().raw()["windows"][0], area, 4.0);
                    ws.surface.painted = ws.surface.placement.panes.clone();
                    ws.update_painted_grids(&metrics, area, 1.0, Instant::now());
                    let painted = ws.surface.painted.clone();
                    ws.place_notes(&painted, window);
                    let note = ws.surface.note_bounds["b1"];
                    let gutter = ws.surface.placement.dividers.iter().find(|d| d.before == "f1").unwrap().bounds;
                    let at = point(gutter.center().x, note.center().y);
                    assert!(note.contains(&at) && gutter.contains(&at), "{note:?} {gutter:?}");
                    let card = ws.surface.placement.floats[0].bounds;
                    assert!(!crate::header::bar(card).contains(&at), "below the card's own bar");
                    assert!(ws.divider_at(at).is_some(), "the card's gutter is there");
                    assert_eq!(ws.note_under(at), None, "the note behind the card is hidden there");
                    ws.mouse_down(&press(MouseButton::Left, at, false), window, cx);
                    ws.surface.drag = None;
                    control
                })
                .unwrap();
            // The press went to the gutter: nothing chose b1.
            let requests = requests_after(&rt, &mut peer);
            assert!(methods(&requests, "session.focus_block").is_empty(), "{requests:?}");
        },
    );
}
