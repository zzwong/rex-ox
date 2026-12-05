use gpui_kit::{px, size};
use serde_json::json;

use super::*;

#[test]
fn moved_pane_leaves_no_exit_ghost_but_an_ordinary_close_does() {
    let now = Instant::now();
    let mut preview = Presentation::default();
    preview.submitted_transfer("moved".into(), "from".into(), Some("to".into()), None, 10, now);
    let mut view = json!({"revision":11, "active_window_id":"from", "windows":[{"window_id":"to", "layers":[
        {"kind":"tiled", "blocks":[{"block_id":"remaining"}], "layout":{"block_id":"remaining"}}
    ]}]});
    assert!(!preview.suppress_exit(SessionView::of(&view), "moved", Some("from")));
    view["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(json!({"block_id":"moved"}));
    assert!(!preview.suppress_exit(SessionView::of(&view), "moved", Some("to")));
    assert!(preview.suppress_exit(SessionView::of(&view), "moved", Some("from")));
    assert!(preview.settle.is_none());
}

#[test]
fn new_tab_pill_replaces_the_placeholder_only_once_the_moved_pane_is_alone() {
    let now = Instant::now();
    let mut preview = Presentation::default();
    preview.submitted_transfer("moved".into(), "from".into(), None, Some(point(px(300.), px(25.))), 10, now);
    let mut view = json!({"revision":11, "active_window_id":"new", "windows":[{"window_id":"new", "layers":[
        {"kind":"tiled", "blocks":[{"block_id":"holder"},{"block_id":"moved"}],"layout":{"block_id":"moved"}}
    ]}]});
    preview.observe(11, SessionView::of(&view).active_window(), now);
    assert_eq!(preview.new_tab_landing(SessionView::of(&view)), None);
    assert_eq!(preview.raised(), None);
    view["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().remove(0);
    preview.observe(11, SessionView::of(&view).active_window(), now);
    assert_eq!(preview.new_tab_landing(SessionView::of(&view)), Some("new"));
    assert_eq!(preview.raised(), Some("moved"));
}

#[test]
fn transfer_settles_above_tiles_from_the_release_position() {
    let now = Instant::now();
    let area = Bounds::new(point(px(0.0), px(10.0)), size(px(800.0), px(480.0)));
    let end = Bounds::new(point(px(0.0), px(10.0)), size(px(400.0), px(480.0)));
    let mut preview = Presentation::default();
    preview.submitted_transfer(
        "moved".into(),
        "from".into(),
        Some("to".into()),
        Some(point(px(600.0), px(0.0))),
        10,
        now,
    );
    preview.retire(|_| false);
    preview.tab_changed();
    let view = json!({"revision":11, "active_window_id":"to", "windows":[{"window_id":"to", "layers":[
        {"kind":"tiled", "blocks":[{"block_id":"moved"}], "layout":{"block_id":"moved"}}
    ]}]});
    preview.observe(11, SessionView::of(&view).active_window(), now);
    let start = preview.entering_bounds("moved", end, area).unwrap();
    assert_eq!(start.center().x, px(600.0));
    assert_eq!(start.top(), area.top());
    let mut motion = BoundsSpring::new(start, crate::motion::PANE_SPLIT);
    motion.set(end);
    let mut motions = HashMap::from([("moved".into(), motion)]);
    preview.settle_finished(&motions);
    assert_eq!(preview.raised(), Some("moved"));
    motions.get_mut("moved").unwrap().step(crate::motion::Style::Off, now);
    preview.settle_finished(&motions);
    assert_eq!(preview.raised(), None);
}
