use ghostty_vt::{Terminal, terminal::Options};
use gpui_kit::{KeyUpEvent, Keystroke, Modifiers, NoopTextSystem, VisualTestContext};
use rex_core::{pane::Pane, session::SHELL_FLAVOR};

use super::{super::presenters::Scope, *};
use crate::settings::{ClosePolicy, ToolbarLayout};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Question {
    /// **Filter Tabs** has the keys, and the new root keeps that field.
    Filter,
    EmptySession,
    TabWindow,
    /// The checks before the question are done, but it isn't up yet.
    Unasked,
    Paste,
}

/// Whether a prompt is up, and whether the stage has the keys.
fn focus(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> (bool, bool) {
    cx.run_until_parked();
    workspace.update(cx, |ws, window, _| (window.has_active_prompt(), ws.surface.focus.is_focused(window))).unwrap()
}

fn switch_hosts_with(question: Question, workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) {
    let mut view = focused_pane_view(SHELL_FLAVOR);
    view["session_id"] = json!("fixture");
    view["revision"] = json!(3);
    let mut old_view = view.clone();
    if question == Question::EmptySession {
        old_view["windows"] = json!([]);
    }
    let (rt, mut peer, mut closes, checks) = workspace
        .update(cx, |ws, window, cx| {
            let (rt, _listener, peer) = bootstrap_test_terminal_peer(ws);
            assert!(install_test_switch(ws, "fixture", old_view.clone(), cx));
            ws.settings.close_policy = ClosePolicy::Always;
            ws.surface.focus.focus(window, cx);
            let closes = install_test_ordered_queue(ws);
            let (messages, mut inbox) = mpsc::unbounded_channel();
            ws.msg_tx = messages;
            match question {
                Question::Filter => {
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.focus_sidebar_filter(window, cx);
                    ws.command_in(Command::CloseCurrentTab, window, cx);
                }
                Question::Unasked => ws.command_in(Command::CloseCurrentTab, window, cx),
                Question::EmptySession => ws.command_in(Command::CloseSession, window, cx),
                Question::TabWindow => {
                    ws.open_test_presenter_scope(Scope::Tab("w1".into()), cx);
                    assert!(ws.queue_presented_tab_close("fixture", "w1", ws.accepted_epoch()));
                }
                Question::Paste => {
                    let terminal = Terminal::new(Options::default()).unwrap();
                    install_test_mirror(ws, "b1", Pane::for_terminal(terminal).unwrap());
                    ws.paste_into("b1", "Alpha\nBeta".into(), cx);
                }
            }
            let checks = inbox.try_recv().ok().map(|ask| {
                ws.on_msg(ask, cx);
                (ws.attachments.clone().unwrap(), ws.accepted_epoch())
            });
            (rt, peer, closes, checks)
        })
        .unwrap();
    if let Some((attachments, connection)) = checks {
        rt.block_on(async {
            for (method, reply) in [
                ("session.attach", json!({"view":old_view})),
                ("session.list_blocks", json!({"blocks":[{"block_id":"b1"}]})),
            ] {
                let mut call = drag_resize::next_request(&mut peer).await;
                while call["method"] != method {
                    call = drag_resize::next_request(&mut peer).await;
                }
                drag_resize::reply(&mut peer, call["id"].clone(), reply).await;
            }
            // The checks hold the attachment gate until they are done.
            tokio::time::timeout(Duration::from_secs(3), attachments.begin(connection)).await.unwrap().unwrap();
        });
    }
    // A frame can keep the replaced workspace alive.
    let old_root = workspace.root(cx).unwrap();
    if question != Question::Unasked {
        assert_eq!(focus(workspace, cx), (true, false), "{question:?}");
        // The empty session's question takes no answer at first.
        cx.executor().advance_clock(Duration::from_millis(300));
    }

    let (ctl, events, mut new_peer) = rt.block_on(super::test_control_peer());
    let host = "http://lab-beta.invalid";
    workspace
        .update(cx, |ws, _, cx| {
            ws.local_server = host.into();
            ws.switches.host = Some(PendingHostSwitch {
                seq: 1,
                address: host.into(),
                remote_control_host: None,
                target: session::HostTarget::Default,
                intent: SwitchIntent::Chosen,
                handle: rt.spawn(std::future::pending()),
                sidebar_close: None,
                notification_raise: None,
            });
            let attached = session::AttachedHost {
                server: host.into(),
                instance_id: None,
                connection: ctl.connection(),
                ctl: ctl.clone(),
                events,
                session_id: "fixture".into(),
                view,
                sessions: Vec::new(),
                seq: 0,
            };
            let now = cx.background_executor().now();
            ws.on_host_switch_ready(1, "Lab Beta".into(), attached, now, None, None, cx);
        })
        .unwrap();
    if question == Question::Filter {
        // The new root reads its layout from disk, and only a sidebar draws the field.
        workspace.update(cx, |ws, _, _| ws.settings.toolbar_layout = ToolbarLayout::Left).unwrap();
    }
    if question != Question::Unasked {
        // The last step ends the pause, but no frame has shown the question gone.
        for pause in [0, 299, 1] {
            cx.executor().advance_clock(Duration::from_millis(pause));
            assert_eq!(focus(workspace, cx), (true, false), "{question:?} after {pause} ms");
            // The text has no key binding, so it goes to whatever input handler the window has.
            cx.simulate_input("é");
            cx.simulate_keystrokes("tab");
            if question != Question::Paste {
                cx.simulate_keystrokes("enter");
                cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse("enter").unwrap() });
                for button in ["keep-running", "confirm-close-policy"] {
                    let button = cx.debug_bounds(button).expect("the question's button").center();
                    cx.simulate_click(button, Modifiers::default());
                }
                cx.simulate_keystrokes("escape");
            }
        }
        if question == Question::Paste {
            cx.simulate_keystrokes("escape");
        } else {
            assert_eq!(focus(workspace, cx), (true, false), "{question:?} waits for a frame");
            cx.update(|window, cx| window.simulate_next_frame(cx));
        }
    }
    // Typed on the first frame without the question, with no draw in between.
    cx.simulate_input("é");
    assert_eq!(focus(workspace, cx), (false, true), "{question:?} is over");
    assert_eq!(workspace.update(cx, |ws, _, _| ws.endpoint().to_owned()).unwrap(), host);
    cx.simulate_keystrokes("up");
    ctl.send("fixture.marker", Value::Null);
    let mut sent = Vec::new();
    loop {
        let call = rt.block_on(drag_resize::next_request(&mut new_peer));
        match call["method"].as_str().unwrap() {
            "fixture.marker" => break,
            "client.key" => sent.push(json!([call["payload"]["key"]["key"], call["payload"]["key"]["text"]])),
            "session.destroy" | "session.close_window" | "block.close" | "block.method" => {
                sent.push(call["payload"].clone())
            }
            _ => {}
        }
    }
    let typed = [json!(["unidentified", "é"]), json!(["arrow_up", ""])];
    assert_eq!(sent, typed, "{question:?}: only the later keys reach the new host, once each");
    assert!(!closes.holds_close(), "{question:?}: nothing closes on the old host");
    drop(old_root);
}

#[::core::prelude::v1::test]
fn an_open_question_keeps_the_keys_when_a_host_switch_lands() {
    let name = "an_open_question_keeps_the_keys_when_a_host_switch_lands";
    with_test_text_workspace(
        module_path!(),
        name,
        |_| Arc::new(NoopTextSystem),
        |workspace, cx| {
            cx.update(|_, cx| bind_keys(cx));
            for question in
                [Question::Filter, Question::EmptySession, Question::TabWindow, Question::Unasked, Question::Paste]
            {
                cx.update(|window, cx| {
                    let rt = window.root::<Workspace>().unwrap().unwrap().read(cx).rt.clone();
                    window.replace_root(cx, |window, cx| super::test_workspace_root(&rt, window, cx));
                });
                switch_hosts_with(question, workspace, cx);
            }
        },
    );
}
