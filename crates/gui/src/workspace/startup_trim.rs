use gpui_kit::{Bounds, Pixels, Window};

use super::Workspace;

impl Workspace {
    pub(crate) fn trim_after_initial_paint(&self, window: &Window, drawn: &[(String, Bounds<Pixels>)], settled: bool) {
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        glibc::after_paint(self, window, drawn, settled);
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        let _ = (window, drawn, settled);
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod glibc {
    use std::sync::Once;

    use gpui_kit::App;

    use super::*;
    use crate::workspace::Link;

    static STARTUP_TRIM: Once = Once::new();

    pub(super) fn after_paint(ws: &Workspace, window: &Window, drawn: &[(String, Bounds<Pixels>)], settled: bool) {
        schedule(ws, window, drawn, settled, &STARTUP_TRIM, |cx| {
            cx.background_executor()
                .spawn(async {
                    // SAFETY: glibc allows concurrent calls with its allocation APIs.
                    unsafe { libc::malloc_trim(0) };
                })
                .detach();
        });
    }

    fn schedule(
        ws: &Workspace,
        window: &Window,
        drawn: &[(String, Bounds<Pixels>)],
        settled: bool,
        once: &'static Once,
        queue: impl FnOnce(&App) + 'static,
    ) {
        // Loading placeholders can paint before the first terminal snapshots and glyphs.
        if once.is_completed()
            || !settled
            || !window.is_visible()
            || !matches!(ws.status(), Link::Up | Link::Restored(_))
            || drawn.is_empty()
            || drawn.iter().any(|(block, _)| {
                let terminal = ws.block_presentation(block).view == rex_core::block_view::View::Terminal;
                terminal && crate::stage::ready_terminal_frame(ws.terminals.get(block), terminal).is_none()
            })
        {
            return;
        }

        // Wait for the painted scene to reach the renderer. A window closed or
        // hidden before the next frame leaves the call for another workspace.
        window.on_next_frame(move |window, cx| {
            if window.is_visible() {
                once.call_once(|| queue(cx));
            }
        });
    }

    #[cfg(test)]
    mod tests {
        use std::{cell::Cell, rc::Rc};

        use super::*;
        use crate::workspace::tests::{
            focused_pane_view, mark_test_attached, open_test_workspace, show_test_snapshot,
            with_test_clipboard_workspace,
        };

        #[test]
        fn closing_during_startup_leaves_one_call_for_two_workspaces() {
            static ONCE: Once = Once::new();
            with_test_clipboard_workspace(
                module_path!(),
                "closing_during_startup_leaves_one_call_for_two_workspaces",
                |closed, app| {
                    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
                    let (first, second) =
                        app.update(|cx| (open_test_workspace(rt.handle(), cx), open_test_workspace(rt.handle(), cx)));
                    let drawn = [("b1".into(), Bounds::default())];
                    let calls = Rc::new(Cell::new(0));
                    let queue = {
                        let calls = calls.clone();
                        move |_: &App| calls.set(calls.get() + 1)
                    };
                    app.update(|cx| {
                        closed
                            .update(cx, |ws, window, cx| {
                                show_test_snapshot(ws, focused_pane_view("com.superlogical.onboarding.onboarding"));
                                schedule(ws, window, &drawn, true, &ONCE, |_| panic!("trimmed while connecting"));
                                window.simulate_next_frame(cx);
                                assert!(!ONCE.is_completed());
                                mark_test_attached(ws);
                                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                                schedule(ws, window, &drawn, true, &ONCE, |_| {
                                    panic!("trimmed before the terminal frame")
                                });
                                window.simulate_next_frame(cx);
                                assert!(!ONCE.is_completed());
                                show_test_snapshot(ws, focused_pane_view("com.superlogical.onboarding.onboarding"));
                                schedule(ws, window, &drawn, true, &ONCE, |_| panic!("trimmed for a closed window"));
                                window.remove_window();
                            })
                            .unwrap();
                    });
                    app.update(|cx| {
                        assert!(closed.update(cx, |_, _, _| ()).is_err());
                        assert!(!ONCE.is_completed(), "closing before the next frame leaves the trim available");
                        for handle in [first, second] {
                            handle
                                .update(cx, |ws, window, _| {
                                    mark_test_attached(ws);
                                    show_test_snapshot(ws, focused_pane_view("com.superlogical.onboarding.onboarding"));
                                    schedule(ws, window, &drawn, true, &ONCE, queue.clone());
                                })
                                .unwrap();
                        }
                        assert!(!ONCE.is_completed(), "the trim waits for the next frame");
                        for handle in [first, second] {
                            handle.update(cx, |_, window, cx| window.simulate_next_frame(cx)).unwrap();
                        }
                    });
                    assert_eq!(calls.get(), 1, "one visible workspace queues the trim on its next frame");
                    assert!(ONCE.is_completed());
                },
            );
        }
    }
}
