use std::sync::Arc;

use gpui_kit::{HeadlessAppContext, PlatformInput};
use serde_json::json;

use super::*;
use crate::{
    marks::test_scene::SceneProbe,
    settings::ToolbarLayout,
    workspace::tests::{
        install_test_mirror, show_test_session, show_test_snapshot, test_workspace_child, test_workspace_root,
    },
};

#[::core::prelude::v1::test]
fn pane_title_card_opens_after_the_delay_and_wraps_inside_the_window() {
    let name = "pane_title_card_opens_after_the_delay_and_wraps_inside_the_window";
    if !test_workspace_child(module_path!(), name, |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let probe = SceneProbe::default();
    let mut app = probe.app_with_text_system(Arc::new(gpui_wgpu::CosmicTextSystem::new("IBM Plex Sans")));
    let full = format!("{} ~/project", "W".repeat(173));
    let ws = app.open_window(size(px(800.), px(500.)), |window, cx| {
        gpui_kit::init(cx);
        crate::scrollbars::install(cx);
        cx.new(|cx| {
            let mut ws = test_workspace_root(rt.handle(), window, cx);
            ws.settings.toolbar_layout = ToolbarLayout::Above;
            ws.settings.pane_headers = HeaderMode::Always;
            show_test_session(&mut ws, "s");
            show_test_snapshot(&mut ws, json!({"session_id":"s", "revision":1, "active_window_id":"w", "windows":[{
                "window_id":"w", "focused_block_id":"left", "layers":[{"layer_id":"base", "kind":"tiled",
                    "blocks":[{"block_id":"left"},{"block_id":"top"},{"block_id":"right", "label":full, "host":"lab-remote"}],
                    "layout":{"split":{"direction":"horizontal", "ratio":0.79,
                        "before":{"block_id":"left"}, "after":{"split":{"direction":"vertical", "ratio":0.86,
                            "before":{"block_id":"top"}, "after":{"block_id":"right"}}}}}
                }]
            }]}));
            ws.activity.load_front("s", "right", &json!({"child":{"pid":10, "name":"sh", "cwd":"/home/lab/other"}, "home":"/home/lab"}), 1);
            let term = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 80, rows: 24, max_scrollback: 1000 }).unwrap();
            install_test_mirror(&mut ws, "left", rex_core::pane::Pane::for_terminal(term).unwrap());
            ws
        })
    }).unwrap();
    ws.update(&mut app, |ws, window, cx| {
        window.activate_window();
        ws.surface.focus.focus(window, cx);
    })
    .unwrap();
    let root = ws.root(&mut app).unwrap();
    let capture = |app: &mut HeadlessAppContext| {
        app.update_window(ws.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let theme = root.read(cx).base_interface_theme();
            let scene = probe.capture(window);
            let quad = scene.quads.iter().find(|q| q.background.as_solid() == Some(alpha(theme.raised, 0.98)))?;
            let count = |ink| {
                scene
                    .glyphs
                    .iter()
                    .filter(|g| {
                        g.color == color(ink)
                            && g.order >= quad.order
                            && !quad.bounds.intersect(&g.bounds).intersect(&g.content_mask.bounds).is_empty()
                    })
                    .count()
            };
            let [text, detail] = [theme.text, theme.muted].map(count);
            let scale = window.scale_factor();
            let r = quad.bounds;
            Some((
                b(r.left().0 / scale, r.top().0 / scale, r.size.width.0 / scale, r.size.height.0 / scale),
                text,
                detail,
            ))
        })
        .unwrap()
    };
    let send = |app: &mut HeadlessAppContext, event| {
        app.update_window(ws.into(), |_, window, cx| window.dispatch_event(event, cx)).unwrap();
    };
    let motion = |position| PlatformInput::MouseMove(MouseMoveEvent { position, ..Default::default() });
    let _ = capture(&mut app);
    let left = app.update(|cx| root.read(cx).painted_bounds("left").unwrap());
    let right = app.update(|cx| root.read(cx).painted_bounds("right").unwrap());
    let hover = right.origin + point(px(19.), px(HEADER / 2.));
    let empty = point(left.center().x, left.top() + px(HEADER / 2.));
    let settle = |app: &mut HeadlessAppContext| {
        app.run_until_parked();
        app.advance_clock(crate::tooltip::DELAY);
        capture(app)
    };
    let open = |app: &mut HeadlessAppContext| {
        send(app, motion(hover));
        assert!(capture(app).is_none(), "the card waits for the delay");
        settle(app).expect("the pane title card is painted after the delay")
    };
    let (card, text, detail) = open(&mut app);
    assert!(card.left() >= px(0.) && card.right() <= px(800.));
    assert!(card.top() >= px(0.) && card.bottom() < hover.y);
    assert!(card.size.width <= px(320.) && card.size.height > px(48.));
    assert_eq!(text, full.chars().filter(|c| !c.is_whitespace()).count(), "all title glyphs are visible");
    ws.update(&mut app, |ws, _, _| {
        ws.activity.terminals.get_mut("right").unwrap().cwd = Some("/home/lab/project".into())
    })
    .unwrap();
    let (deduped, _, host) = capture(&mut app).unwrap();
    assert!(
        host > 0 && detail > host && deduped.size.height < card.size.height,
        "only the host remains below the title"
    );

    let click = point(card.left() + px(16.), deduped.center().y);
    assert!(left.contains(&click));
    let down = MouseDownEvent { position: click, button: MouseButton::Left, click_count: 1, ..Default::default() };
    send(&mut app, PlatformInput::MouseDown(down));
    app.update(|cx| {
        assert!(matches!(root.read(cx).surface.drag, Some(Drag::Select(_))), "the card must pass the press to the pane")
    });
    assert!(capture(&mut app).is_none(), "mouse press");
    let up = MouseUpEvent { position: click, button: MouseButton::Left, click_count: 1, ..Default::default() };
    send(&mut app, PlatformInput::MouseUp(up));

    let leave = motion(right.origin + point(px(19.), px(HEADER - 2.)));
    let key =
        KeyDownEvent { keystroke: Keystroke::parse("escape").unwrap(), is_held: false, prefer_character_input: false };
    let exit = MouseExitEvent { position: hover, ..Default::default() };
    let paths = ExternalPaths(["/lab/sample.txt".into()].into_iter().collect());
    let drag = FileDropEvent::Entered { position: hover, paths };
    for (reason, event) in [
        ("leave the pill", leave),
        ("key press", PlatformInput::KeyDown(key)),
        ("window exit", PlatformInput::MouseExited(exit)),
        ("drag start", PlatformInput::FileDrop(drag)),
    ] {
        open(&mut app);
        send(&mut app, event);
        assert!(settle(&mut app).is_none(), "{reason}");
    }

    send(&mut app, PlatformInput::FileDrop(FileDropEvent::Exited));
    let button = point(left.right() - px(BTN_INSET + BTN / 2.), empty.y);
    send(&mut app, motion(button));
    std::thread::sleep(crate::tooltip::DELAY);
    assert_eq!(capture(&mut app).unwrap().0.size.height, px(24.), "buttons keep their own tooltip");
    send(&mut app, motion(empty));
    assert!(settle(&mut app).is_none(), "empty space has no tooltip");

    ws.update(&mut app, |ws, _, _| ws.settings.pane_headers = HeaderMode::Hover).unwrap();
    open(&mut app);
    ws.update(&mut app, |ws, _, cx| {
        let mut view = ws.snapshot().raw().clone();
        view["revision"] = json!(2);
        let layer = &mut view["windows"][0]["layers"][0];
        layer["blocks"].as_array_mut().unwrap().pop();
        layer["layout"]["split"]["after"] = json!({"block_id":"top"});
        show_test_snapshot(ws, view);
        cx.notify();
    })
    .unwrap();
    assert!(capture(&mut app).is_none(), "pane close");
}
