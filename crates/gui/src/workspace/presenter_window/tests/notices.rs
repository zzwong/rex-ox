use std::sync::Arc;

use super::*;
use crate::{settings::ToolbarLayout, workspace::tests::with_test_text_workspace};
use gpui_kit::{VisualTestContext, px, size};

#[::core::prelude::v1::test]
fn long_notice_keeps_dismiss_inside_narrow_presenters() {
    let name = "long_notice_keeps_dismiss_inside_narrow_presenters";
    with_test_text_workspace(
        module_path!(),
        name,
        |_| Arc::new(::gpui::NoopTextSystem::new()),
        |owner, cx| {
            let scopes =
                [Scope::Tab("shown-tab".into()), Scope::Layer { tab: "shown-tab".into(), layer: "float".into() }];
            let windows = owner
                .update(cx, |ws, _, cx| {
                    let mut view = main_tab_view(1, "shown-tab", &["shown-tab"]);
                    view["windows"][0]["layers"].as_array_mut().unwrap().push(json!({
                        "layer_id": "float", "kind": "floating", "bounds": [0.1, 0.1, 0.8, 0.8],
                        "layout": {"block_id": "float-pane"},
                        "blocks": [{"block_id": "float-pane", "flavor": "com.superlogical.terminal.shell"}],
                    }));
                    assert!(install_test_switch(ws, "fixture", view, cx));
                    ws.motion = crate::motion::Style::Off;
                    scopes.map(|scope| {
                        let presenter = ws.open_test_presenter_scope(scope, cx).downcast::<PresenterWindow>().unwrap();
                        let token = presenter.read(cx).unwrap().token;
                        ws.pane_window_notice(token, crate::workspace::directional_hold::PASTE_NOT_SENT, false);
                        presenter
                    })
                })
                .unwrap();
            for layout in [ToolbarLayout::Above, ToolbarLayout::Left, ToolbarLayout::Right] {
                owner.update(cx, |ws, _, _| ws.settings.toolbar_layout = layout).unwrap();
                for (presenter, width, height) in
                    [(windows[0], 460.0, 300.0), (windows[1], 196.0, crate::chrome::TITLE_H + 60.0)]
                {
                    let mut view = VisualTestContext::from_window(presenter.into(), cx);
                    view.simulate_resize(size(px(width), px(height)));
                    view.update(|window, cx| {
                        window.refresh();
                        window.draw(cx).clear(cx);
                    });
                    let dismiss = view.debug_bounds("pane-window-notice-dismiss").expect("visible Dismiss button");
                    assert!(dismiss.size.width > px(0.0) && dismiss.size.height > px(0.0));
                    assert!(dismiss.left() >= px(8.0) && dismiss.right() <= px(width - 8.0), "{layout:?}: {dismiss:?}");
                    assert!(
                        dismiss.top() >= px(crate::chrome::TITLE_H) && dismiss.bottom() <= px(height),
                        "{layout:?}: {dismiss:?}"
                    );
                }
            }
        },
    );
}
