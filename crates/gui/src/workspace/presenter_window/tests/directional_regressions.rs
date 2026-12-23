use super::*;
use crate::workspace::tests::{open_test_workspace, test_workspace_child};
use gpui_kit::TestApp;

fn fixture(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut TestApp)) {
    if !test_workspace_child(module_path!(), name, |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let mut app = TestApp::with_text_system_and_assets(
        std::sync::Arc::new(gpui_kit::NoopTextSystem::new()),
        std::sync::Arc::new(crate::icons::AppIcons),
    );
    let owner = app.update(|cx| open_test_workspace(rt.handle(), cx));
    app.update(|cx| {
        owner
            .update(cx, |ws, window, cx| {
                window.activate_window();
                ws.surface.focus.focus(window, cx);
                ws.clock = std::time::Instant::now();
            })
            .unwrap()
    });
    test(owner, &mut app);
}

#[::core::prelude::v1::test]
fn refused_forwarded_press_cannot_repeat() {
    fixture("refused_forwarded_press_cannot_repeat", |owner, app| {
        let (_rt, _peer, mut ordered) = app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_view(1, TARGET));
                    present(ws, "peer", cx);
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}));
                    let (tx, ordered) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    window.activate_window();
                    ws.surface.focus.focus(window, cx);
                    (rt, peer, ordered)
                })
                .unwrap()
        });
        main_key(app, owner, "alt-f6", 72, "press");
        let Ok(first @ Ordered::BindingKey { .. }) = ordered.try_recv() else {
            panic!("the first press must have been queued");
        };
        assert!(app.read(|cx| owner.read(cx).unwrap().main_window_input_pending()));
        main_key(app, owner, "alt-f6", 72, "release");
        main_key(app, owner, "alt-f6", 72, "press");
        assert!(ordered.try_recv().is_err(), "the second press must be refused");
        assert!(app.read(|cx| owner.read(cx).unwrap().repeat_for("f6", None).is_none()), "refused press can repeat");
        drop(first);
    });
}
