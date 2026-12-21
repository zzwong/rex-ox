use gpui_kit::{TestAppContext, TestDispatcher, point, px, size};

use super::*;
use crate::tooltip::Colors;

fn text(window: u64, key: &str) -> Hover {
    Hover {
        key: key.into(),
        window,
        bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(100.0), px(25.0))),
        body: Body::Text { label: key.to_owned().into(), hint: None },
        side: Side::Below,
        colors: Colors { ground: 0, edge: 0 },
    }
}

fn tab(window: u64, key: &str) -> Hover {
    Hover {
        body: Body::ToolbarTab { title: key.to_owned().into(), window: key.to_owned().into() },
        ..text(window, key)
    }
}

#[::core::prelude::v1::test]
fn nested_hover_falls_back_to_its_parent() {
    let callbacks = HoverCallbacks::default();
    callbacks.enter(tab(1, "row"));
    callbacks.enter(text(1, "button"));
    assert_eq!(callbacks.latest(1).unwrap().key, "button");
    callbacks.leave("button");
    assert_eq!(callbacks.latest(1).unwrap().key, "row");
}

#[::core::prelude::v1::test]
fn replacing_a_hover_updates_it_without_moving_it_ahead_of_its_button() {
    let callbacks = HoverCallbacks::default();
    callbacks.enter(tab(1, "row"));
    callbacks.enter(text(1, "button"));
    callbacks.enter(Hover { side: Side::Above, ..tab(1, "row") });
    assert_eq!(callbacks.latest(1).unwrap().key, "button");
    callbacks.leave("button");
    assert_eq!(callbacks.latest(1).unwrap().side, Side::Above);
}

#[::core::prelude::v1::test]
fn a_dismissed_hover_card_waits_for_leave() {
    let callbacks = HoverCallbacks::default();
    let mut tips = HoverTips::new(callbacks.clone());
    let hover = tab(1, "row");
    let p = hover.bounds.center();
    callbacks.enter(hover.clone());
    assert!(tips.reconcile(1, p, false));
    assert!(tips.dismiss_card());
    assert!(!tips.reconcile(1, p, false));
    assert!(tips.shown().is_none());

    let mut replacement = HoverTips::new(callbacks.clone());
    assert!(replacement.shown().is_none());
    assert!(replacement.reconcile(1, p, false));
    assert!(!tips.reconcile(1, p, false));

    callbacks.leave("row");
    assert!(!tips.reconcile(1, p, false));
    callbacks.enter(hover);
    assert!(tips.reconcile(1, p, false));
    assert_eq!(tips.shown().unwrap().hover.key, "row");
}

#[::core::prelude::v1::test]
fn a_hover_without_layout_is_pruned_even_without_leave() {
    let callbacks = HoverCallbacks::default();
    let mut tips = HoverTips::new(callbacks.clone());
    let hover = text(1, "button");
    let p = hover.bounds.center();
    callbacks.enter(hover);
    callbacks.mark_laid_out("button", 1);
    callbacks.begin_frame(1);
    assert!(tips.reconcile(1, p, false));
    assert!(!callbacks.laid_out("button", 1), "the overlay needs a mark from this frame");
    callbacks.begin_frame(1);
    assert!(callbacks.latest(1).is_none());
    assert!(!tips.reconcile(1, p, false));
    assert!(tips.shown().is_none());
}

#[::core::prelude::v1::test]
fn closing_a_window_cleans_up_even_without_a_workspace() {
    let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
    let first = cx.add_window(|_, _| gpui_kit::Empty);
    let second = cx.add_window(|_, _| gpui_kit::Empty);
    let (a, b) = (first.window_id().as_u64(), second.window_id().as_u64());
    let callbacks = cx.update(HoverCallbacks::for_app);
    let other_handle = cx.update(HoverCallbacks::for_app);
    let mut first_tips = HoverTips::new(callbacks.clone());
    let mut second_tips = HoverTips::new(other_handle.clone());
    let hover = text(a, "first");
    let p = hover.bounds.center();
    callbacks.enter(hover);
    other_handle.enter(text(b, "second"));
    callbacks.mark_laid_out("first", a);
    other_handle.mark_laid_out("second", b);
    assert!(first_tips.reconcile(a, p, false));
    assert!(second_tips.reconcile(b, p, false));
    first_tips.reset();
    assert_eq!(second_tips.shown().unwrap().hover.key, "second");
    assert_eq!(callbacks.latest(b).unwrap().key, "second");
    callbacks.begin_frame(a);
    assert!(callbacks.laid_out("second", b));
    callbacks.mark_laid_out("first", a);
    drop(first_tips);

    cx.update(|cx| first.update(cx, |_, window, _| window.remove_window()).unwrap());
    assert!(!callbacks.laid_out("first", a));
    assert!(callbacks.latest(a).is_none());
    assert!(callbacks.laid_out("second", b));
    assert_eq!(callbacks.latest(b).unwrap().key, "second");
}

#[::core::prelude::v1::test]
fn equal_hover_keys_replace_and_leave_by_key_alone() {
    let callbacks = HoverCallbacks::default();
    callbacks.enter(text(1, "same"));
    callbacks.enter(text(1, "first"));
    callbacks.enter(text(2, "second"));
    callbacks.enter(text(2, "same"));
    assert_eq!(callbacks.latest(1).unwrap().key, "first");
    assert_eq!(callbacks.latest(2).unwrap().key, "second", "replacement kept its first position");
    callbacks.close_window(1);
    callbacks.leave("second");
    assert_eq!(callbacks.latest(2).unwrap().key, "same");
    callbacks.leave("same");
    assert!(callbacks.latest(2).is_none());
}

#[::core::prelude::v1::test]
fn leaving_an_old_row_does_not_clear_the_current_highlight() {
    let callbacks = HoverCallbacks::default();
    assert!(callbacks.track_highlight("old", true));
    assert!(callbacks.track_highlight("new", true));
    assert!(!callbacks.track_highlight("old", false));
    assert!(callbacks.highlights("new"));
    assert!(callbacks.track_highlight("new", false));
    assert!(!callbacks.highlights("new"));
}
