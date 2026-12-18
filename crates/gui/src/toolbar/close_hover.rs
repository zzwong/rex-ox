//! The tab close buttons hover like the pane header's **Close**, and guard a press as they appear.

use std::time::{Duration, Instant};

use gpui_kit::{
    App, AppContext, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, WindowHandle, point, px, size,
};
use rex_core::session::SessionEntry;
use serde_json::json;

use crate::{
    chrome::CLOSE_READY,
    header::CLOSE_HOVER_WASH,
    motion::Style,
    settings::{ColorScheme, ToolbarLayout},
    theme::{Theme, alpha},
    workspace::{
        Workspace,
        tests::{bootstrap_test_control, connect_test_peer, install_test_switch, with_test_workspace_using},
    },
};

/// Finds where a hovered **Close** paints its danger wash.
fn find_danger_wash(
    workspace: WindowHandle<Workspace>,
    cx: &mut App,
    points: impl IntoIterator<Item = Point<Pixels>>,
) -> Option<Point<Pixels>> {
    let wash = workspace.read(cx).unwrap().interface_theme().danger;
    let wash = alpha(wash, CLOSE_HOVER_WASH);
    for at in points {
        cx.update_window(workspace.into(), |_, window, cx| {
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                    position: at,
                    pressed_button: None,
                    modifiers: Default::default(),
                }),
                cx,
            );
            window.refresh();
            window.draw(cx).clear(cx);
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        let hit = cx
            .update_window(workspace.into(), |_, window, _| {
                let scale = window.scale_factor();
                window.painted_quads().into_iter().any(|q| {
                    q.background.as_solid() == Some(wash)
                        && q.bounds.contains(&at.map(|p| gpui_kit::ScaledPixels(p.as_f32() * scale)))
                })
            })
            .unwrap();
        if hit {
            return Some(at);
        }
    }
    None
}

pub(crate) fn grid(x: std::ops::Range<i32>, y: std::ops::Range<i32>, step: usize) -> Vec<Point<Pixels>> {
    y.step_by(step).flat_map(|y| x.clone().step_by(step).map(move |x| point(px(x as f32), px(y as f32)))).collect()
}

fn two_tabs() -> serde_json::Value {
    json!({"session_id": "fixture", "active_window_id": "fixture-tab-0", "revision": 1, "windows": [
        {"window_id": "fixture-tab-0", "label": "Tab 0"},
        {"window_id": "fixture-tab-1", "label": "Tab 1"},
    ]})
}

/// Shows the two fixture tabs in a 1000 by 700 window, with animations off.
fn open(workspace: WindowHandle<Workspace>, cx: &mut App, layout: ToolbarLayout, scheme: ColorScheme) {
    cx.update_window(workspace.into(), |_, window, cx| {
        window.resize(size(px(1000.), px(700.)));
        window.bounds_changed(cx);
    })
    .unwrap();
    workspace
        .update(cx, |ws, _, cx| {
            ws.settings.toolbar_layout = layout;
            ws.settings.color_scheme = scheme;
            ws.theme = Theme::for_appearance(scheme == ColorScheme::Dark);
            ws.sidebar_open = layout.has_sidebar();
            ws.motion = Style::Off;
            assert!(install_test_switch(ws, "fixture", two_tabs(), cx));
            ws.sessions.load(
                vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                0,
                ws.sessions.epoch(),
            );
        })
        .unwrap();
}

/// Where the tab strip is: the toolbar's row, or the sidebar's tab list.
fn strip(layout: ToolbarLayout) -> Vec<Point<Pixels>> {
    if layout.has_sidebar() { grid(0..260, 30..300, 9) } else { grid(0..1000, 0..60, 9) }
}

fn run(name: &'static str, layout: ToolbarLayout, scheme: ColorScheme) {
    with_test_workspace_using(module_path!(), name, true, move |workspace, cx| {
        open(workspace, cx, layout, scheme);
        let dark = workspace.read(cx).unwrap().interface_theme().dark;
        assert_eq!(dark, scheme == ColorScheme::Dark);
        // Each probe draws two frames. A 9 px stride still crosses the 18 px
        // sidebar button and the 20 px toolbar button away from their edges.
        let found = find_danger_wash(workspace, cx, strip(layout));
        assert!(found.is_some(), "{name}: hovering a tab's close button paints the danger wash");
        let quiet = if layout.has_sidebar() { grid(400..900, 100..600, 40) } else { grid(0..1000, 300..600, 40) };
        assert!(find_danger_wash(workspace, cx, quiet).is_none(), "{name}: nothing else paints the danger wash");
    });
}

#[::core::prelude::v1::test]
fn toolbar_tab_close_hovers_danger_in_dark() {
    run("toolbar_tab_close_hovers_danger_in_dark", ToolbarLayout::Above, ColorScheme::Dark);
}

#[::core::prelude::v1::test]
fn toolbar_tab_close_hovers_danger_in_light() {
    run("toolbar_tab_close_hovers_danger_in_light", ToolbarLayout::Above, ColorScheme::Light);
}

#[::core::prelude::v1::test]
fn sidebar_tab_close_hovers_danger_in_dark() {
    run("sidebar_tab_close_hovers_danger_in_dark", ToolbarLayout::Left, ColorScheme::Dark);
}

#[::core::prelude::v1::test]
fn sidebar_tab_close_hovers_danger_in_light() {
    run("sidebar_tab_close_hovers_danger_in_light", ToolbarLayout::Left, ColorScheme::Light);
}

/// Over the panes, away from every tab.
const AWAY: Point<Pixels> = Point { x: px(600.), y: px(450.) };

fn send(workspace: WindowHandle<Workspace>, cx: &mut App, input: PlatformInput) {
    cx.update_window(workspace.into(), |_, window, cx| {
        window.dispatch_event(input, cx);
    })
    .unwrap();
}

fn draw(workspace: WindowHandle<Workspace>, cx: &mut App) {
    cx.update_window(workspace.into(), |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    })
    .unwrap();
}

/// Moves the pointer to `at` and draws what comes out under it.
fn move_to(workspace: WindowHandle<Workspace>, cx: &mut App, at: Point<Pixels>, held: bool) {
    let pressed_button = held.then_some(MouseButton::Left);
    send(
        workspace,
        cx,
        PlatformInput::MouseMove(MouseMoveEvent { position: at, pressed_button, ..Default::default() }),
    );
    draw(workspace, cx);
}

fn press(workspace: WindowHandle<Workspace>, cx: &mut App, at: Point<Pixels>) {
    let down = MouseDownEvent { position: at, button: MouseButton::Left, click_count: 1, ..Default::default() };
    send(workspace, cx, PlatformInput::MouseDown(down));
}

fn release(workspace: WindowHandle<Workspace>, cx: &mut App, at: Point<Pixels>) {
    let up = MouseUpEvent { position: at, button: MouseButton::Left, click_count: 1, ..Default::default() };
    send(workspace, cx, PlatformInput::MouseUp(up));
}

/// The armed close's key and the tab a click last went to, clearing both.
fn take_outcome(workspace: WindowHandle<Workspace>, cx: &mut App) -> (Option<String>, Option<String>) {
    workspace
        .update(cx, |ws, _, _| {
            let armed = ws.armed_close.take().map(|(key, _)| key);
            let clicked = ws.surface.last_click.take().map(|(key, _)| key);
            (armed, clicked.and_then(|key| key.strip_prefix("w:").map(str::to_owned)))
        })
        .unwrap()
}

fn take_armed(workspace: WindowHandle<Workspace>, cx: &mut App) -> Option<String> {
    workspace.update(cx, |ws, _, _| ws.armed_close.take().map(|(key, _)| key)).unwrap()
}

fn clicked_tab(workspace: WindowHandle<Workspace>, cx: &mut App) -> Option<String> {
    workspace
        .update(cx, |ws, _, _| {
            ws.surface.last_click.as_ref().and_then(|(key, _)| key.strip_prefix("w:").map(str::to_owned))
        })
        .unwrap()
}

/// Presses a close button on arrival, then after it rests.
fn press_on_arrival_then_after_rest(name: &'static str, layout: ToolbarLayout) {
    with_test_workspace_using(module_path!(), name, true, move |workspace, cx| {
        open(workspace, cx, layout, ColorScheme::Dark);
        let at = find_danger_wash(workspace, cx, strip(layout)).expect("a tab's close button comes out");

        move_to(workspace, cx, AWAY, false);
        move_to(workspace, cx, at, false);
        press(workspace, cx, at);
        release(workspace, cx, at);
        let (armed, clicked) = take_outcome(workspace, cx);
        assert_eq!(armed, None, "{name}: a press as the button comes out does not start a close");
        let tab = clicked.expect("a press as the button comes out goes to the tab");

        move_to(workspace, cx, AWAY, false);
        move_to(workspace, cx, at, false);
        std::thread::sleep(CLOSE_READY + Duration::from_millis(50));
        press(workspace, cx, at);
        release(workspace, cx, at);
        let (armed, clicked) = take_outcome(workspace, cx);
        assert_eq!(clicked, None, "{name}: a press on a settled button stays on the button");
        let armed = armed.expect("a press on a settled button starts a close");
        if layout.has_sidebar() {
            assert!(armed.ends_with(&format!("close:fixture:{tab}")), "{name}: armed {armed}, not {tab}");
        } else {
            assert_eq!(armed, tab, "{name}: the close armed is the pressed tab's");
        }
    });
}

#[::core::prelude::v1::test]
fn toolbar_tab_close_ignores_a_press_as_it_comes_out() {
    press_on_arrival_then_after_rest("toolbar_tab_close_ignores_a_press_as_it_comes_out", ToolbarLayout::Above);
}

#[::core::prelude::v1::test]
fn sidebar_tab_close_ignores_a_press_as_it_comes_out() {
    press_on_arrival_then_after_rest("sidebar_tab_close_ignores_a_press_as_it_comes_out", ToolbarLayout::Left);
}

fn press_on_arrival_twice(name: &'static str, layout: ToolbarLayout) {
    with_test_workspace_using(module_path!(), name, true, move |workspace, cx| {
        open(workspace, cx, layout, ColorScheme::Dark);
        let at = find_danger_wash(workspace, cx, strip(layout)).expect("a tab's close button comes out");

        move_to(workspace, cx, AWAY, false);
        move_to(workspace, cx, at, false);
        press(workspace, cx, at);
        release(workspace, cx, at);
        assert_eq!(take_armed(workspace, cx), None, "{name}: the first press does not start a close");
        let tab = clicked_tab(workspace, cx).expect("the first press goes to the tab");

        std::thread::sleep(Duration::from_millis(200));
        press(workspace, cx, at);
        release(workspace, cx, at);
        assert_eq!(take_armed(workspace, cx), None, "{name}: the second press does not start a close");
        let renamed = workspace.read(cx).unwrap().rename.as_ref().and_then(|rename| match &rename.target {
            crate::rename::Target::Tab(tab) => Some(tab.clone()),
            _ => None,
        });
        let clicked = clicked_tab(workspace, cx);
        assert!(
            clicked.as_deref() == Some(tab.as_str()) || renamed.as_deref() == Some(tab.as_str()),
            "{name}: the second press goes to the tab {tab}, not {clicked:?} or {renamed:?}"
        );
    });
}

#[::core::prelude::v1::test]
fn toolbar_tab_close_guards_the_second_press_of_a_double_click() {
    press_on_arrival_twice("toolbar_tab_close_guards_the_second_press_of_a_double_click", ToolbarLayout::Above);
}

#[::core::prelude::v1::test]
fn sidebar_tab_close_guards_the_second_press_of_a_double_click() {
    press_on_arrival_twice("sidebar_tab_close_guards_the_second_press_of_a_double_click", ToolbarLayout::Left);
}

#[::core::prelude::v1::test]
fn toolbar_tab_close_counts_its_wait_from_when_it_starts_to_come_out() {
    with_test_workspace_using(
        module_path!(),
        "toolbar_tab_close_counts_its_wait_from_when_it_starts_to_come_out",
        true,
        |workspace, cx| {
            open(workspace, cx, ToolbarLayout::Above, ColorScheme::Dark);
            let at =
                find_danger_wash(workspace, cx, strip(ToolbarLayout::Above)).expect("a tab's close button comes out");
            move_to(workspace, cx, AWAY, false);
            move_to(workspace, cx, at, false);
            press(workspace, cx, at);
            release(workspace, cx, at);
            let tab = take_outcome(workspace, cx).1.expect("the press goes to the tab under the button");
            move_to(workspace, cx, AWAY, false);

            workspace.update(cx, |ws, _, _| ws.motion = Style::Natural).unwrap();
            // One frame: the button has only started to fade in.
            move_to(workspace, cx, at, false);
            std::thread::sleep(CLOSE_READY + Duration::from_millis(50));
            let (shown, closes) = workspace
                .update(cx, |ws, _, _| {
                    let shown = ws.row_springs.get(&format!("p:{tab}")).map(|(_, spring)| spring.value());
                    (shown, ws.close_guard.press(&format!("toolbar-close:{tab}"), Instant::now(), false))
                })
                .unwrap();
            assert!(shown.is_some_and(|shown| shown > 0.0 && shown < 1.0), "the button is still fading in: {shown:?}");
            assert!(closes, "the wait runs from the first frame the button is out, not from full");
        },
    );
}

#[::core::prelude::v1::test]
fn enter_on_a_focused_tab_close_closes_at_once() {
    with_test_workspace_using(module_path!(), "enter_on_a_focused_tab_close_closes_at_once", true, |workspace, cx| {
        open(workspace, cx, ToolbarLayout::Above, ColorScheme::Dark);
        move_to(workspace, cx, AWAY, false);
        let tab = "fixture-tab-1";
        let pill = workspace.read(cx).unwrap().toolbar.tab_focus.get(tab).expect("the tab takes focus").clone();
        cx.update_window(workspace.into(), |_, window, cx| window.focus(&pill, cx)).unwrap();
        draw(workspace, cx);
        cx.update_window(workspace.into(), |_, window, cx| window.focus_next(cx)).unwrap();
        draw(workspace, cx);
        let enter = Keystroke { key: "enter".into(), key_char: None, modifiers: Modifiers::default() };
        send(
            workspace,
            cx,
            PlatformInput::KeyDown(gpui_kit::KeyDownEvent {
                keystroke: enter.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
        );
        send(workspace, cx, PlatformInput::KeyUp(gpui_kit::KeyUpEvent { keystroke: enter }));
        let (armed, clicked) = take_outcome(workspace, cx);
        assert_eq!(armed.as_deref(), Some(tab), "Enter on the focused close button starts a close at once");
        assert_eq!(clicked, None);
    });
}

#[::core::prelude::v1::test]
fn a_press_as_the_toolbar_close_comes_out_can_drag_the_tab() {
    with_test_workspace_using(
        module_path!(),
        "a_press_as_the_toolbar_close_comes_out_can_drag_the_tab",
        true,
        |workspace, cx| {
            // A tab drags only while the window is connected.
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (_listener, ctl, _events, _peer) = runtime.block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let (ctl, events, peer) = connect_test_peer(&listener).await;
                (listener, ctl, events, peer)
            });
            workspace
                .update(cx, |ws, _, _| {
                    ws.rt = runtime.handle().clone();
                    bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                })
                .unwrap();
            open(workspace, cx, ToolbarLayout::Above, ColorScheme::Dark);
            assert!(workspace.read(cx).unwrap().is_connected());
            let at =
                find_danger_wash(workspace, cx, strip(ToolbarLayout::Above)).expect("a tab's close button comes out");

            move_to(workspace, cx, AWAY, false);
            move_to(workspace, cx, at, false);
            press(workspace, cx, at);
            move_to(workspace, cx, point(at.x - px(40.), at.y), true);
            assert!(
                workspace.read(cx).unwrap().tab_reorder.carrying(),
                "the press drags the tab like a press on its title"
            );
            assert_eq!(workspace.read(cx).unwrap().armed_close, None);
            workspace.update(cx, |ws, _, _| ws.tab_reorder.cancel()).unwrap();
        },
    );
}
