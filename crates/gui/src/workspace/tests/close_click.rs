use std::time::Duration;

use gpui_kit::{Modifiers, VisualTestContext, point, px, size};
use rex_core::session::SessionEntry;
use serde_json::{Value, json};

use super::{bootstrap_test_terminal_peer, install_test_switch};
use crate::{
    chrome::CLOSE_READY,
    motion::Style,
    settings::{ToolbarBehavior, ToolbarLayout},
    workspace::{Ordered, ordered_queue},
};

fn view(revision: u64) -> Value {
    json!({
        "session_id": "fixture",
        "revision": revision,
        "active_window_id": "fixture-tab-0",
        "windows": [
            {"window_id": "fixture-tab-0", "label": "Tab 0"},
            {"window_id": "fixture-tab-1", "label": "Tab 1"},
        ]
    })
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }
}

fn take_close(rx: &mut ordered_queue::OrderedRx) -> (String, Value) {
    match rx.try_recv() {
        Ok(Ordered::Close(close, _)) => {
            let (method, payload) = close.test_request();
            (method.to_owned(), payload.clone())
        }
        Ok(_) => panic!("expected a close request"),
        Err(error) => panic!("no close request was queued: {error:?}"),
    }
}

#[::core::prelude::v1::test]
fn a_single_click_closes_the_toolbar_sidebar_and_presented_tab() {
    let name = "a_single_click_closes_the_toolbar_sidebar_and_presented_tab";
    super::with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.simulate_resize(size(px(1280.0), px(800.0)));
        let (_rt, _listener, _peer, mut closes) = workspace
            .update(cx, |ws, _, cx| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                ws.motion = Style::Off;
                assert!(install_test_switch(ws, "fixture", view(1), cx));
                ws.sessions.load(
                    vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                    0,
                    ws.sessions.epoch(),
                );
                let (tx, rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                (rt, listener, peer, rx)
            })
            .unwrap();

        draw(cx);
        let pill = cx.debug_bounds("pill:fixture-tab-1").expect("toolbar tab").center();
        cx.simulate_mouse_move(pill, None, Modifiers::default());
        draw(cx);
        let at = cx.debug_bounds("debug-close:fixture-tab-1").expect("toolbar close button").center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        draw(cx);
        std::thread::sleep(CLOSE_READY + Duration::from_millis(50));
        cx.simulate_click(at, Modifiers::default());
        assert_eq!(
            take_close(&mut closes),
            ("session.close_window".into(), json!({"session_id": "fixture", "window_id": "fixture-tab-1"}))
        );
        assert!(closes.try_recv().is_err());

        cx.simulate_mouse_move(point(px(1200.0), px(700.0)), None, Modifiers::default());
        workspace
            .update(cx, |ws, window, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Left;
                ws.sidebar_open = true;
                ws.focus_sidebar_filter(window, cx);
                ws.sidebar_filter_move(1, cx);
            })
            .unwrap();
        draw(cx);
        let at = cx.debug_bounds("debug-sidebar-close:fixture:fixture-tab-1").expect("sidebar close button").center();
        std::thread::sleep(CLOSE_READY + Duration::from_millis(50));
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_click(at, Modifiers::default());
        assert_eq!(
            take_close(&mut closes),
            ("session.close_window".into(), json!({"session_id": "fixture", "window_id": "fixture-tab-1"}))
        );
        assert!(closes.try_recv().is_err());

        let selected = workspace
            .update(cx, |ws, window, cx| {
                ws.focus_sidebar_filter(window, cx);
                let targets = ws.sidebar_navigable();
                let ix = ws.sidebar_state.clamped_selection(targets.len()).unwrap();
                targets[ix].2.clone()
            })
            .unwrap();
        assert_eq!(selected, "fixture-tab-1");
        cx.simulate_keystrokes("shift-delete");
        cx.run_until_parked();
        assert_eq!(
            take_close(&mut closes),
            ("session.close_window".into(), json!({"session_id": "fixture", "window_id": "fixture-tab-1"}))
        );
        assert!(closes.try_recv().is_err());

        workspace
            .update(cx, |ws, window, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.open_test_presenter("fixture-tab-0", cx);
                window.activate_window();
            })
            .unwrap();
        draw(cx);
        let at = cx.debug_bounds("presented-close-tab").expect("presented Close Tab button").center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_click(at, Modifiers::default());
        assert_eq!(
            take_close(&mut closes),
            ("session.close_window".into(), json!({"session_id": "fixture", "window_id": "fixture-tab-0"}))
        );
        assert!(closes.try_recv().is_err());
    });
}
