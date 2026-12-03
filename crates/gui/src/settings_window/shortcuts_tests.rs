use super::*;
use crate::workspace::tests::with_test_clipboard_workspace_configured;

#[::core::prelude::v1::test]
fn shortcut_filter_stays_put_and_edits_reset_the_results_scroll() {
    with_test_clipboard_workspace_configured(
        module_path!(),
        "shortcut_filter_stays_put_and_edits_reset_the_results_scroll",
        |child, home| {
            child.env(crate::bounds::BOUNDS_ENV, home.join("bounds.jsonl"));
        },
        |_, app| {
            let page = Page::Section(Section::Shortcuts);
            let settings = app.update(|cx| {
                let path = Settings::settings_path().unwrap();
                let local = path.with_file_name("local.sock").to_str().unwrap().to_owned();
                open_with(
                    page,
                    false,
                    Settings::default(),
                    None,
                    local.clone(),
                    Default::default(),
                    crate::diagnostics::local(&local, false, true),
                    None,
                    cx,
                )
                .unwrap()
            });
            let draw = |cx: &mut App| {
                cx.update_window(settings.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            };
            let filter_bounds = || {
                let log = std::fs::read_to_string(std::env::var_os(crate::bounds::BOUNDS_ENV).unwrap()).unwrap();
                log.lines()
                    .rev()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                    .find(|control| control["id"] == "shortcut-filter")
                    .expect("filter reports bounds")
            };
            app.update(draw);
            let before = filter_bounds();
            assert!(before["y"].as_i64().is_some_and(|y| y > 0));
            let scroll =
                app.update(|cx| settings.update(cx, |sw, _, _| sw.detail_scroll(ScrollId::Page(page))).unwrap());
            app.update(|cx| {
                cx.update_window(settings.into(), |_, window, cx| {
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: scroll.bounds().center(),
                            delta: ScrollDelta::Pixels(point(px(0.0), -scroll.max_offset().y)),
                            modifiers: Default::default(),
                            touch_phase: TouchPhase::Moved,
                            source: ScrollSource::Pointer,
                        }),
                        cx,
                    );
                })
                .unwrap();
                draw(cx);
            });
            assert!(scroll.offset().y < px(-100.0), "results did not scroll");
            assert_eq!(filter_bounds(), before, "scrolling moved the filter");

            // Whitespace is a real edit but does not shrink the results. GPUI
            // clamping the offset to a shorter list cannot pass this check.
            app.update(|cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        sw.shortcut_filter_input.update(cx, |input, cx| input.replace_all(" ", window, cx));
                    })
                    .unwrap();
            });
            app.update(draw);
            app.update(|cx| assert_eq!(settings.read(cx).unwrap().shortcut_filter, " "));
            assert_eq!(scroll.offset().y, px(0.0), "filter edits must show results from the start");
            assert_eq!(filter_bounds(), before);
        },
    );
}
